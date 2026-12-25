#!/usr/bin/env python3
"""Exercise the packaged settings and real wallpapers on private Sway outputs."""
import argparse
import contextlib
import ctypes
import json
import os
from pathlib import Path
import runpy
import signal
import socket
import tempfile
import threading
import time
import tomllib

P = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F = P['F']
require, until, live, receipt, push = (F[n] for n in ('require', 'until', 'live', 'receipt', 'push'))
A, B = F['TARGET'], F['PEER']
MAGENTA, CYAN, GREEN = (255, 0, 255), (0, 255, 255), (0, 255, 0)


def udp_owner(pid, port):
    addr = f'0100007F:{port:04X}'
    with contextlib.suppress(FileNotFoundError, ProcessLookupError):
        entries = Path(f'/proc/{pid}/net/udp').read_text().splitlines()[1:]
        owned = set()
        for fd in Path(f'/proc/{pid}/fd').iterdir():
            with contextlib.suppress(FileNotFoundError):
                owned.add(os.readlink(fd))
        return sum(f'socket:[{fields[9]}]' in owned for line in entries
                   if (fields := line.split())[1] == addr) == 1
    return False


def renderer_argv(pid):
    return os.fsdecode(Path(f'/proc/{pid}/cmdline').read_bytes()).rstrip('\0').split('\0')


def clock_controls(d):
    click_words = P['click_scene_widget']
    for i in range(8):
        lines = F['read_ui'](d, 'beat-clock-controls', enlarge=True)
        words = ' '.join(w['text'].casefold() for line in lines for w in line)
        if 'paperbeat' in words or 'beat clock' in words:
            click_words(d, 'enable-beat-clock', ['beat', 'clock'])
            return
        if i == 0 and 'shader & audio' in words and 'audio source' not in words:
            click_words(d, 'expand-shader-audio', ['shader', '&', 'audio'])
        P['scroll_details'](d, 3)
    raise AssertionError('Beat clock control was not rendered')


def clock_recipe(d, title):
    words = title.casefold().split()
    for _ in range(6):
        for cutoff in (100, 80, False):
            for line in F['read_ui'](d, 'find-clock-recipe', threshold=cutoff, enlarge=True):
                for i in range(len(line) - len(words) + 1):
                    choice = line[i:i + len(words)]
                    if [w['text'].casefold() for w in choice] != words:
                        continue
                    first, last = choice[0], choice[-1]
                    x = (int(first['left']) + int(last['left']) + int(last['width'])) // 2
                    y = int(first['top']) + int(first['height']) // 2
                    F['click'](d, x, y)
                    receipt(d, 'pick-clock-recipe', title=title, click=[x, y])
                    return
        P['scroll_details'](d, 2)
    raise AssertionError(f'Beat recipe not rendered: {title}')


def round_six_clock(d, profile, children, expect_children, owner):
    # Require an isolated network namespace for the fixed default port.
    require([name for _, name in socket.if_nameindex()] == ['lo'], 'run the clock gate in private loopback')
    earlier = expect_children(A, B)
    original = profile.read_bytes()
    P['scroll_details'](d, -40)
    monitor(d, A)
    clock_controls(d)
    clock_recipe(d, 'Vignette Pulse')
    require(children() == earlier and not udp_owner(earlier[A], 41920)
            and profile.read_bytes() == original, 'draft-only edits changed playback or saved')
    push(d, 'apply-default-beat-clock', f'Apply to {A}')
    first = until('real PaperToy listener on default UDP port', lambda: (pid if (pid := children().get(A))
                                                                        and udp_owner(pid, 41920) else None))
    until('default port saved', lambda: profile.read_bytes() != original)
    expect_children(A, B)
    argv = renderer_argv(first)
    require('--no-audio' in argv and 'vignette-pulse' in argv and '--audio-reactive' not in argv
            and children()[B] == earlier[B], 'clock-only Apply opened capture or touched its peer')
    receipt(d, 'clock-only applied with default loopback socket', pid=first, port=41920, peer=earlier[B])
    F['pixels'](d, 'clock-no-signal-is-neutral', A, GREEN, corners_only=True)

    rect = F['window'](d, owner)['rect']
    status_crop = (rect['x'] + 365, rect['y'] + 80, rect['width'] - 375, rect['height'] - 120)

    def clock_words(label):
        return ' '.join(w['text'] for line in F['read_ui'](d, label, enlarge=True, crop=status_crop) for w in line)

    def clock_status(label, phrase, *, sender=None, beat=b''):
        def visible():
            if sender is not None:
                sender.sendto(beat, ('127.0.0.1', 41920))
            words = clock_words(label)
            return words if phrase.casefold() in words.casefold() else None
        return until('visible ' + phrase, visible)

    if d.args.managed_clock_status:
        # Selecting a recipe can leave the status just above the visible fold.
        P['scroll_details'](d, -40)
        time.sleep(.45)  # Let the canvas finish scrolling before looking for the row.
        for _ in range(8):
            if 'waiting for beat clock' in clock_words('find-managed-clock-status').casefold():
                break
            P['scroll_details'](d, 4)
            time.sleep(.45)
        clock_status('managed-clock-waiting', 'Waiting for beat clock')
        require(not udp_owner(owner, 41920), 'Settings opened a second clock listener')
        before_status = profile.read_bytes()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
        # Keep a clock source advancing while slow software-rendered frames
        # are sampled; resetting to one fixed beat on every screenshot can
        # keep the visual effect between impacts for the entire probe.
        stop_packets = threading.Event()
        began = time.monotonic()

        def pulse_packets():
            while not stop_packets.is_set():
                beat = 64 + 2 * (time.monotonic() - began)
                sender.sendto(f'PAPERBEAT/1 120 {beat:.5f} 4 1 0 runepaper-test'.encode(),
                              ('127.0.0.1', 41920))
                stop_packets.wait(.035)

        def painted_beat():
            w, h, rgb, ppm = F['frame'](d, A)
            corners = [rgb[(y*w+x)*3+1] for x, y in [(2, 2), (w-3, h-3)]]
            if all(10 < g < 250 for g in corners):
                (d.logs / 'clock-signal-pixels.ppm').write_bytes(ppm)
                return corners
        packets = threading.Thread(target=pulse_packets)
        packets.start()
        try:
            if d.args.managed_clock_status:
                clock_status('managed-clock-locked', 'Beat clock locked at')
            receipt(d, 'PAPERBEAT packet visibly dimmed the vignette corners',
                    green=until('beat-clock pixels', painted_beat, timeout=20))
        finally:
            stop_packets.set()
            packets.join()
    F['pixels'](d, 'clock-expired-is-neutral', A, GREEN, corners_only=True)
    if d.args.managed_clock_status:
        clock_status('managed-clock-expired', 'Beat clock expired')
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
            clock_status('managed-clock-relock-paused', 'transport paused', sender=sender,
                         beat=b'PAPERBEAT/1 128.25 64.25 4 0 0 runepaper-test')
        require(children() == {A: first, B: earlier[B]} and profile.read_bytes() == before_status,
                'clock status updates restarted playback or changed launcher bytes')
        receipt(d, 'managed clock showed waiting, lock, expiry and paused relock', port=41920, pid=first)

    before = profile.read_bytes()
    # The last argument is a per-launch staging filename, not a renderer setting.
    previous_args = renderer_argv(earlier[B])[:-1]
    require('--beat-clock' not in previous_args, 'peer already has a beat clock')
    F['pixels'](d, 'busy-port-baseline', B, CYAN)
    receipt(d, 'saved peer before clock edits', pid=earlier[B], argv=previous_args)
    P['scroll_details'](d, -40)
    monitor(d, B)
    clock_controls(d)

    def reject_duplicate():
        push(d, 'reject-duplicate-port', f'Apply to {B}')
        P['S']['status'](d, 'duplicate-port-message', 'must be unique across monitors')
        require(children() == {A: first, B: earlier[B]} and profile.read_bytes() == before,
                'duplicate port replaced a renderer or changed the profile')

    if d.args.managed_clock_status:
        paused = b'PAPERBEAT/1 128.25 64.25 4 0 0 runepaper-test'
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
            clock_status('managed-clock-before-peer-apply', '128.25 BPM (transport paused)',
                         sender=sender, beat=paused)
            os.kill(first, signal.SIGSTOP)
            try:
                clock_status('managed-clock-delayed', 'temporarily unavailable')
                reject_duplicate()  # This Apply publishes a full report while A is held.
                clock_status('managed-clock-delayed-after-peer-apply', 'temporarily unavailable')
                require(children() == {A: first, B: earlier[B]} and profile.read_bytes() == before,
                        'a delayed telemetry reply stopped playback or rewrote the launcher')
            finally:
                with contextlib.suppress(ProcessLookupError):
                    os.kill(first, signal.SIGCONT)
            clock_status('managed-clock-recovered', '128.25 BPM (transport paused)',
                         sender=sender, beat=paused)
        require(children() == {A: first, B: earlier[B]} and profile.read_bytes() == before,
                'same-tempo recovery restarted playback or changed launcher bytes')
        receipt(d, 'same-tempo clock recovered after peer Apply without replacing either renderer',
                bpm=128.25, pid=first, peer=earlier[B])
    else:
        reject_duplicate()

    P['click_scene_widget'](d, 'beat-clock-port-edit', ['41920'])
    P['ctrl_key'](d, 'a')
    d.run('wtype', '-s', '150', '-d', '70', '41921', '-s', '100')
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as blocker:
        blocker.bind(('127.0.0.1', 41921))
        push(d, 'apply-busy-port', f'Apply to {B}')

        def restored_peer():
            pid = children().get(B)
            if pid is not None and not Path(f'/proc/{earlier[B]}').exists():
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    if renderer_argv(pid)[:-1] == previous_args:
                        return pid

        restored = until('busy port restored the saved peer renderer arguments', restored_peer)
        F['pixels'](d, 'busy-port-restored-wallpaper', B, CYAN)
        require(expect_children(A, B) == {A: first, B: restored} and restored_peer() == restored
                and not udp_owner(restored, 41921) and profile.read_bytes() == before,
                'busy port did not keep the restored wallpaper and saved profile')
        receipt(d, 'saved peer repainted while alternate port was still blocked', pid=restored,
                argv=renderer_argv(restored)[:-1], port=41921, unchanged_pid=first)
    push(d, 'apply-available-port', f'Apply to {B}')
    second = until('real PaperToy listener on alternate port', lambda: (pid if (pid := children().get(B))
                                                                       and udp_owner(pid, 41921) else None))
    until('alternate port saved', lambda: profile.read_bytes() != before)
    expect_children(A, B)
    require(children()[A] == first, 'starting the second clock touched the first monitor')
    if d.args.managed_clock_status:
        require(not any(udp_owner(owner, port) for port in (41920, 41921)), 'Settings bound a clock port')
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
        for port in (41920, 41921):
            sender.sendto(b'PAPERBEAT/1 120 64.25 4 1 0 runepaper-test', ('127.0.0.1', port))
    receipt(d, 'separate sockets after duplicate and busy-port failures', monitors={A: first, B: second})
    push(d, 'pause-beat-clock', 'Pause wallpaper')
    expect_children()
    until('paused clock renderer PIDs were reaped', lambda: not any(
        Path(f'/proc/{pid}').exists() for pid in (first, second)))
    for port in (41920, 41921):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            probe.bind(('127.0.0.1', port))
    push(d, 'restore-beat-clock', 'Resume wallpaper')
    resumed = expect_children(A, B)
    until('Resume restored both clocks', lambda: udp_owner(resumed[A], 41920) and udp_owner(resumed[B], 41921))
    if d.args.managed_clock_status:
        last = profile.read_bytes()
        push(d, 'clock-app-settings', 'App Settings')
        push(d, 'quiet-clock-on', 'Turn on Quiet mode')
        expect_children()
        until('Quiet reaped both clock renderers', lambda: not any(Path(f'/proc/{pid}').exists()
                                                                  for pid in resumed.values()))
        for port in (41920, 41921):
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
                probe.bind(('127.0.0.1', port))
        push(d, 'quiet-clock-off', 'Turn off Quiet mode')
        P['S']['status'](d, 'clock-quiet-off-message', 'will not restart automatically')
        require(not children() and profile.read_bytes() == last, 'Quiet-off restarted or rewrote clock playback')
        receipt(d, 'Quiet released both managed clock renderers without auto-resume')


def monitor(d, output, *, crop=None):
    # A connector can also appear in the toolbar or collapsed fold caption.
    # Select the connector at the left of a row with an assignment status.
    def locate():
        for mask, enlarge in ((False, False), (True, False), (False, True)):
            words = [word for line in F['read_ui'](d, 'monitor-' + output, mask, enlarge, crop=crop) for word in line]
            for word in words:
                x = int(word['left']) + int(word['width']) // 2
                y = int(word['top']) + int(word['height']) // 2
                if word['text'].upper().strip('.,:;|[]()') == output and any(
                        w['text'].strip('.,:;|[]()').lower() in ('running', 'paused', 'waiting', 'unassigned')
                        and int(w['left']) > x and abs(y - int(w['top']) - int(w['height']) // 2) < 12
                        for w in words):
                    return x, y
    def settled():
        point = locate()
        if point is not None:
            time.sleep(.4)  # Preview creation can move the entire hardware section.
            if locate() == point:
                return point

    point = until('settled assignment row ' + output, settled)
    F['click'](d, *point)
    P['S']['status'](d, 'selected-' + output, f'Display: {output}')
    receipt(d, 'monitor selected without Apply', output=output, click=point)


def test(d, stack):
    F['start'](d, stack)
    # Keep the fixture's virtual pointer extent at 1920×800.
    F['sway'](d, 'output', B, 'mode', '640x800')
    outputs = {o['name']: o['rect'] for o in json.loads(d.run('swaymsg', '-r', '-t', 'get_outputs'))}
    require(outputs[A]['width'] > outputs[A]['height'] and outputs[B]['width'] < outputs[B]['height'], str(outputs))
    receipt(d, 'landscape and portrait outputs', outputs=outputs)
    extra = F['renderer_env'](d)
    if d.args.managed_clock_status:
        extra['LP_NUM_THREADS'] = '2'
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    for name, rgb in [('Magenta', MAGENTA), ('Cyan', CYAN), ('Green', GREEN)]:
        vector = ','.join('1.' if channel else '0.' for channel in rgb)
        (library / f'{name}.glsl').write_text(f'void mainImage(out vec4 c, in vec2 p) {{ c=vec4({vector},1.); }}\n')
    profile = d.config / 'papertoy/launcher.toml'
    cli = d.args.package / 'bin/papertoy-desktop'
    executable = d.args.renderer.with_name('.papertoy-wrapped')
    with d.process('settings', cli, extra=extra, service=False) as app:
        window = F['window'](d)
        owner = window['pid']
        pids = {owner, app.pid}
        F['sway'](d, f'[con_id={window["id"]}]', 'resize set 1140 752, move position center')

        def children():
            result = {}
            for pid in P['direct'](owner):
                try:
                    if Path(f'/proc/{pid}/exe').resolve(strict=True) != executable:
                        continue
                    args = os.fsdecode(Path(f'/proc/{pid}/cmdline').read_bytes()).split('\0')
                except (FileNotFoundError, ProcessLookupError):
                    continue
                require('--output' in args and '--no-audio' in args, str(args))
                output = args[args.index('--output') + 1]
                require(output not in result, f'duplicate renderer for {output}')
                result[output] = pid
            return result

        def expect_children(*outputs):
            def sample():
                current = children()
                return (current,) if set(current) == set(outputs) else None
            found = until(f'owned renderer set {outputs}', sample)[0]
            pids.update(found.values())
            return found

        push(d, 'policy-per-monitor', 'Per Monitor')
        monitor(d, A)
        require(not children() and not profile.exists(), 'selecting a monitor started playback or saved')
        push(d, 'choose-magenta', 'Magenta')
        monitor(d, B)
        push(d, 'choose-cyan', 'Cyan')
        monitor(d, A)
        require(not children() and not profile.exists(), 'switching unsaved drafts started playback or saved')
        P['S']['status'](d, 'restored-magenta-draft', 'Draft: Magenta')
        push(d, 'apply-first', f'Apply to {A}')
        expect_children(A)
        F['pixels'](d, 'magenta-on-landscape', A, MAGENTA, corners_only=True)
        monitor(d, B)
        P['S']['status'](d, 'restored-cyan-draft', 'Draft: Cyan')
        push(d, 'apply-second', f'Apply to {B}')
        original = expect_children(A, B)
        F['pixels'](d, 'cyan-on-portrait', B, CYAN)

        monitor(d, A)
        push(d, 'choose-green', 'Green')
        push(d, 'apply-first-again', f'Apply to {A}')
        F['pixels'](d, 'green-on-landscape', A, GREEN, corners_only=True)
        F['pixels'](d, 'cyan-unchanged-on-portrait', B, CYAN)
        require(children()[B] == original[B], 'the untouched monitor got a different renderer PID')
        def confirmed_green():
            doc = tomllib.loads(profile.read_text())
            assignments = doc['last_confirmed']['assignments']
            return doc if doc['version'] == 3 and assignments[A]['engine']['content']['shader_path'].endswith('Green.glsl') else None
        doc = until('both assignments stored as v3', confirmed_green)
        require(set(doc['last_confirmed']['assignments']) == {A, B}, str(doc))
        raw = profile.read_bytes()
        (d.logs / 'launcher.confirmed.toml').write_bytes(raw)
        receipt(d, 'two assignments saved; peer PID unchanged', children=children(), revision=doc['revision'])

        for quiet in (False, True):
            current = expect_children(A, B)
            if quiet:
                push(d, 'app-settings', 'App Settings')
                push(d, 'quiet-on', 'Turn on Quiet mode')
            else:
                push(d, 'pause', 'Pause wallpaper')
            expect_children()
            # The executable can disappear from /proc/<pid>/exe before the
            # worker waits on the exited child. Require the PID itself to go.
            until(f'reaped paused renderers {current}',
                  lambda: not any(Path(f'/proc/{pid}').exists() for pid in current.values()))
            if quiet:
                push(d, 'wallpaper-from-quiet', 'Wallpaper')
                push(d, 'resume-from-quiet', 'Turn off Quiet mode & Resume')
            else:
                push(d, 'resume', 'Resume wallpaper')
            resumed = expect_children(A, B)
            F['pixels'](d, f'resumed-{quiet}-landscape', A, GREEN, corners_only=True)
            F['pixels'](d, f'resumed-{quiet}-portrait', B, CYAN)
            require(profile.read_bytes() == raw, 'Pause, Resume, or Quiet wrote launcher.toml')
            receipt(d, 'both monitors restored', quiet=quiet, children=resumed)

        if d.args.round6_clock:
            round_six_clock(d, profile, children, expect_children, owner)

        push(d, 'quit', 'Quit Papertoy Desktop')
        quit_status = app.wait(timeout=8)
        remaining = [pid for pid in sorted(pids) if Path(f'/proc/{pid}').exists()]
        require(quit_status == 0 and not remaining,
                f'Quit exited {quit_status}; unreaped renderer or controller PIDs: {remaining}')
        return pids | {p.pid for p in d.children.values()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ('package', 'renderer', 'egl-vendor', 'vulkan-icd'):
        parser.add_argument('--' + option, type=lambda value: Path(value).resolve(strict=True),
                            required=option in ('package', 'renderer'))
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--round6-clock', action='store_true')
    parser.add_argument('--managed-clock-status', action='store_true')
    parser.set_defaults(with_tray=False)
    args = parser.parse_args()
    args.round6_clock |= args.managed_clock_status
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='monitors-') as tmp, contextlib.ExitStack() as stack:
        stack.callback(P['reap'])
        d = F['Desktop'](Path(tmp), evidence, args)
        pids = test(d, stack)
    F['SHARED']['checkpoint']()
    require(not any(map(live, pids)) and not Path(tmp).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: independent monitors', stopped=sorted(pids), runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
