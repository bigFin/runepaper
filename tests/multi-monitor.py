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
import tempfile
import time
import tomllib

P = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F = P['F']
require, until, live, receipt, push = (F[n] for n in ('require', 'until', 'live', 'receipt', 'push'))
A, B = F['TARGET'], F['PEER']
MAGENTA, CYAN, GREEN = (255, 0, 255), (0, 255, 255), (0, 255, 0)


def monitor(d, output):
    # A connector can also appear in the toolbar or collapsed fold caption.
    # Select the connector at the left of a row with an assignment status.
    def locate():
        for mask, enlarge in ((False, False), (True, False), (False, True)):
            words = [word for line in F['read_ui'](d, 'monitor-' + output, mask, enlarge) for word in line]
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
    parser.set_defaults(with_tray=False)
    args = parser.parse_args()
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
