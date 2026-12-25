#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Exercise packaged RunePaper and independently built paperdrop on private Sway."""
import argparse
import contextlib
import ctypes
import hashlib
import json
from pathlib import Path
import runpy
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
import tomllib

pipes = runpy.run_path(str(Path(__file__).with_name('pipes-package.py')))
package, F, S = (pipes[k] for k in ('package', 'F', 'S'))
A = package['A']
until, require, push, receipt = (F[k] for k in ('until', 'require', 'push', 'receipt'))


def settings_window(d, owner):
    # Shader and font caches are cold in the private HOME on every start.
    def focused():
        require(owner.poll() is None, f'Settings exited early ({owner.returncode})')
        windows = F['toplevels'](d)
        require(len(windows) <= 1, 'duplicate Settings windows')
        if windows and windows[0]['visible'] and windows[0]['focused']:
            require(windows[0]['pid'] == owner.pid, 'Settings belongs to a different controller')
            return windows[0]
    return until('one focused Settings window', focused, timeout=28)


def child_of(owner, bin_, live_flag=None):
    return next((row for row in pipes['engine_children'](owner, bin_)
                 if live_flag is None or live_flag in row[2]), None)


def gone(pid):
    return not Path('/proc', str(pid)).exists()


def animated(d, label):
    def images():
        seen = []
        for i in range(3):
            _, _, pixels, ppm = F['frame'](d, F['PEER'])
            h = hashlib.sha256(pixels).hexdigest()
            if len(set(pixels)) > 32 and h not in seen:
                (d.logs / f'{label}-{i}.ppm').write_bytes(ppm)
                seen.append(h)
        return seen if len(seen) >= 2 else None
    receipt(d, label, output=F['PEER'], hashes=until('two different MilkDrop frames', images))


def preset_sources(args):
    flags = ('--preset', '--preset-dir', '--bundled-preset', '--mashup-dir', '--mashup-seed',
             '--deck-b', '--deck-b-bundled')
    return {flag: args[args.index(flag) + 1] for flag in flags if flag in args}


def confirm_drop(d, owner, file, revision, label, preset=None, deck_b=None, sources=None, *, engine_bin=None):
    def saved_revision():
        with contextlib.suppress(FileNotFoundError):
            return tomllib.loads(file.read_text())['revision'] == revision
    until(f'confirmed profile revision {revision}', saved_revision)

    def selected_child():
        child = child_of(owner, engine_bin or d.args.drop, '--status-fd')
        if child and preset_sources(child[2]) == (sources or {}):
            return child
    pid, exe, args = until('owned paperdrop wallpaper with selected sources', selected_child)
    require(args[args.index('--output') + 1] == F['PEER'] and
            not {'--audio', '--audio-source', '--test-beat', '--export-still-png'}.intersection(args),
            f'wrong live flags: {args}')
    S['status'](d, label + '-confirmed', 'Confirmed MilkDrop')
    raw = file.read_bytes()
    cfg = tomllib.loads(raw.decode())
    require(cfg['version'] == 2 and cfg['revision'] == revision, f'wrong confirmed profile version/revision: {cfg}')
    profile = cfg['last_confirmed']
    engine = profile['engine']
    drop = engine['settings']
    require(profile['selected_output'] == F['PEER'] and engine['kind'] == 'drop' and
            drop['preset'] == (preset or {'kind': 'bundled'}) and drop['audio'] == 'off' and
            drop.get('deck_b_bundled') == deck_b and 'deck_b' not in drop, str(cfg))
    (d.logs / (label + '.toml')).write_bytes(raw)
    receipt(d, label + '-child', pid=pid, executable=str(exe), argv=args, revision=revision)
    animated(d, label + '-frames')
    return pid


def choose_deck_b(d, label, value):
    # With both catalogs open, Deck B can be below the fold. Use its own
    # Off/Starter/File row, not another Off button (audio or kaleidoscope).
    def locate():
        rect = F['window'](d)['rect']
        words = [word for line in F['read_ui'](d, label, enlarge=True) for word in line
                 if rect['x'] < int(word['left']) < rect['x'] + rect['width'] // 3]
        for word in words:
            if word['text'].casefold() != value.casefold():
                continue
            y = int(word['top'])
            row = {w['text'].casefold() for w in words if abs(int(w['top']) - y) < 9}
            if {'off', 'starter', 'file'} <= row:
                return (int(word['left']) + int(word['width']) // 2, y + int(word['height']) // 2)

    for scrolled in range(0, 18, 2):
        if scrolled:
            package['scroll_details'](d, 2, sidebar=True)
            time.sleep(.5)
        point = locate()
        if point:
            # The larger catalog can keep this pane scrolling after input.
            # Do not click a position sampled while the row is still moving.
            time.sleep(.35)
            settled = locate()
            if settled and abs(point[1] - settled[1]) <= 2:
                point = settled
                break
            point = None
    require(point is not None, 'could not find Deck B mode row in the sidebar')
    F['click'](d, *point)
    receipt(d, label, control=f'Deck B: {value}', click=point)
    if scrolled:
        package['scroll_details'](d, -scrolled, sidebar=True)


def cycle_wallpaper(d, cli, extra):
    profile = d.root / 'drop-cycle-profile'
    saved = profile / 'launcher.toml'
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    profile.mkdir(mode=0o700)
    saved.write_text(f'version = 2\nrevision = 1\n[last_confirmed]\nselected_output = "{F["PEER"]}"\n'
                     '[last_confirmed.engine]\nkind = "drop"\n'
                     f'[last_confirmed.engine.settings.beat_clock]\nenabled = false\nport = {port}\n')
    saved.chmod(0o600)
    with d.process('drop-cycle', cli, '--drop-renderer', d.args.drop, '--output', F['PEER'],
                   '--profile-dir', profile, extra=extra, service=False) as owner:
        settings_window(d, owner)
        def child():
            return child_of(owner.pid, d.args.drop, '--status-fd')

        log = d.logs / 'drop-cycle.log'
        push(d, 'drop-cycle-apply-legacy-duration', 'Apply wallpaper')
        initial = confirm_drop(d, owner.pid, saved, 2, 'drop-cycle-legacy-duration')
        argv = child()[2]
        require('--preset-duration' in argv and '--beat-clock' not in argv, str(argv))

        def switched(since):
            trace = log.read_bytes()[since:]
            require(b'preset_switch_failed' not in trace, trace.decode(errors='replace'))
            _, _, after_start = trace.partition(b'info: deck A: 01-everforest-pulse.milk\n')
            return b'info: deck A: 02-neon-vortex.milk\n' in after_start

        push(d, 'drop-cycle-seconds', 'Every N seconds')
        pipes['type_field_below'](d, 'drop-cycle-seconds-value', 'Cycle seconds', '5', offset=34)
        offset = log.stat().st_size
        push(d, 'drop-cycle-apply-seconds', 'Apply wallpaper')
        pid = confirm_drop(d, owner.pid, saved, 3, 'drop-cycle-seconds')
        argv = child()[2]
        require(pid != initial and gone(initial), 'legacy renderer survived the cycle mode change')
        require('--preset-duration' not in argv and argv[argv.index('--cycle-seconds') + 1] == '5', str(argv))
        require(tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']['cycle'] == {'seconds': 5},
                'seconds cycling was not saved')
        until('PaperDrop seconds rotation', lambda: switched(offset))

        push(d, 'drop-cycle-bars', 'Every N bars')
        pipes['type_field_below'](d, 'drop-cycle-bars-value', 'Cycle bars', '1', offset=34)
        offset = log.stat().st_size
        push(d, 'drop-cycle-apply-bars', 'Apply wallpaper')
        bars_pid = confirm_drop(d, owner.pid, saved, 4, 'drop-cycle-bars')
        argv = child()[2]
        require(bars_pid != pid and gone(pid), 'changing cycle modes leaked the previous renderer')
        require(not {'--preset-duration', '--cycle-seconds'} & set(argv) and
                argv[argv.index('--cycle-bars') + 1] == '1', str(argv))
        require(argv[argv.index('--beat-clock') + 1] == str(port), str(argv))
        require(not switched(offset), 'PaperDrop switched without a transport clock')
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
            start = time.monotonic()

            def advance():
                beat = (time.monotonic() - start) * 4
                sender.sendto(f'PAPERBEAT/1 240 {beat:.3f} 4 1 {time.monotonic_ns()} runepaper'.encode(),
                              ('127.0.0.1', port))
                return switched(offset)

            until('PaperDrop bar rotation on a private transport clock', advance)
        push(d, 'drop-cycle-quit', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=8) == 0 and gone(bars_pid), 'cycling renderer survived Quit')
        receipt(d, 'PaperDrop rotated Deck A in both modes and reaped both children', seconds=pid, bars=bars_pid)
        return [owner.pid, initial, pid, bars_pid]


def browse_and_mashup(d, cli, extra, bare):
    listing = subprocess.run([d.args.drop, '--list-bundled-presets'], text=True, capture_output=True,
                             stdin=subprocess.DEVNULL, env={**d.env, **extra}, cwd=d.cwd,
                             check=True, timeout=2).stdout.splitlines()
    aurora, lotus = '10-aurora-warp.milk', '07-kaleido-lotus.milk'
    require(len(listing) == len(set(listing)) and len(listing) >= 24
            and {aurora, lotus, '19-everforest-canopy.milk'} <= set(listing), str(listing))
    receipt(d, 'external starter catalog', executable=str(d.args.drop), presets=listing)
    if getattr(d.args, 'r7', False):
        catalog = json.loads(subprocess.check_output(
            [d.args.drop, '--list-bundled-presets-json'], env={**d.env, **extra},
            cwd=d.cwd, stdin=subprocess.DEVNULL, timeout=2))
        require(len(catalog) == 48 and [item['name'] for item in catalog] == listing,
                'Expected 48 JSON starters in published catalog order')

    # Observe the real helper's launch without substituting any PNG or renderer.
    proxy = d.root / 'trace-paperdrop'
    journal = d.logs / 'starter-browser-argv.jsonl'
    proxy.write_text(f'#!{sys.executable}\n'
                     'import json, os, sys\n'
                     'args = sys.argv[1:]\n'
                     f'with open({str(journal)!r}, "a") as f:\n'
                     '    print(json.dumps({"pid": os.getpid(), "argv": args,\n'
                     '                      "displays": [e for e in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET")\n'
                     '                                   if e in os.environ]}), file=f)\n'
                     f'os.execv({str(d.args.drop)!r}, [{str(d.args.drop)!r}, *args])\n')
    proxy.chmod(0o700)

    def entries():
        if journal.exists():
            return [json.loads(line) for line in journal.read_text().splitlines(keepends=True)
                    if line.endswith('\n')]
        return []

    def preview(label, since, expected, flags=None):
        def launched():
            owned = {row[0] for row in pipes['headless_previews'](owner.pid, d.args.drop)}
            return next((row for row in entries()[since:] if '--preview-live' in row['argv']
                         and preset_sources(row['argv']) == expected and row['pid'] in owned
                         and all(flag in row['argv'] and row['argv'][row['argv'].index(flag) + 1] == value
                                 for flag, value in (flags or {}).items())), None)
        row = until('new paperdrop live preview: ' + label, launched)
        args = row['argv']
        require(preset_sources(args) == expected, f'wrong preset flags: {args}, wanted {expected}')
        require(not row['displays'] and '--test-beat' in args and
                not {'--audio', '--audio-source', '--status-fd'}.intersection(args), str(row))
        require(all(flag in args for flag in ('--width', '--height', '--fps')) and
                not {'--output', '--export-still-png'}.intersection(args), str(row))
        assert_current(label, row['pid'])
        receipt(d, label + '-live-test-beat', **row)
        return row['pid']

    def assert_current(label, active):
        known = [row['pid'] for row in entries() if '--preview-live' in row['argv']]
        pipes['assert_active_preview'](d, label, owner.pid, d.args.drop, active, known)

    profile = d.root / 'starter-browser-profile'
    saved = profile / 'launcher.toml'
    with d.process('starter-browser-settings', cli, '--drop-renderer', proxy, '--output', F['PEER'],
                   '--profile-dir', profile, extra=extra, service=False) as owner:
        settings_window(d, owner)
        push(d, 'open-starter-browser', 'MilkDrop')
        preview('all-starters', 0, {})
        pipes['preview_animation'](d, 'drop-live-settings-frames')
        probes = [row['argv'] for row in entries() if row['argv'][0].startswith('--list-bundled-presets')]
        if getattr(d.args, 'r7', False):
            require(probes == [['--list-bundled-presets-json']], f'R7 catalog fallback: {probes}')
        require(probes in ([['--list-bundled-presets-json']],
                           [['--list-bundled-presets-json'], ['--list-bundled-presets']]),
                f'Settings did not discover the bundled catalog once: {probes}')
        package['scroll_details'](d, 12)
        S['status'](d, 'milkdrop-all-displays-control', 'All Displays')
        S['status'](d, 'milkdrop-per-monitor-control', 'Per Monitor')
        S['status'](d, 'milkdrop-fps-cap', 'FPS cap')
        package['scroll_details'](d, -12)
        pipes['preview_animation'](d, 'drop-preview-visible-again')

        push(d, 'choose-starter-deck-b', 'Starter')
        if probes == [['--list-bundled-presets-json']]:
            push(d, 'filter-geometric-starters', 'Geometric')
        # The double-preset controls put the Deck B starter rows below the
        # initial viewport. Keep the mood chips and the first rows on screen.
        package['scroll_details'](d, 2, sidebar=True)
        since = len(entries())
        push(d, 'pick-kaleido-lotus-deck-b', 'Kaleido Lotus')
        deck_b = {'--deck-b-bundled': lotus}
        preview('deck-b-only', since, deck_b)
        if probes == [['--list-bundled-presets-json']]:
            push(d, 'clear-starter-mood-filter', 'All moods')

        package['scroll_details'](d, -30, sidebar=True)
        push(d, 'open-deck-a-starters', 'Pick Starter')
        since = len(entries())
        push(d, 'pick-aurora-warp-deck-a', 'Aurora Warp')
        dual = {'--bundled-preset': aurora, **deck_b}
        dual_preview = preview('two-bundled-decks', since, dual)
        require(not saved.exists() and not child_of(owner.pid, d.args.drop, '--status-fd'),
                'browsing started a wallpaper or wrote the profile')
        F['pixels'](d, 'bare-while-browsing', F['PEER'], bare)
        assert_current('before applying MilkDrop', dual_preview)
        push(d, 'apply-two-bundled-decks', 'Apply wallpaper')
        first = confirm_drop(d, owner.pid, saved, 1, 'two-bundled-decks',
                             {'kind': 'bundled-preset', 'name': aurora}, lotus, dual)
        push(d, 'select-everforest-live', 'Everforest Pulse')
        push(d, 'apply-deck-a-everforest', 'Apply wallpaper')
        named = {'kind': 'bundled-preset', 'name': '01-everforest-pulse.milk'}
        require(confirm_drop(d, owner.pid, saved, 2, 'live-deck-a', named, lotus, dual) == first,
                'PRESET restarted the renderer')
        since = len(entries())
        choose_deck_b(d, 'disable-deck-b-live', 'Off')
        preview('deck-b-off-draft', since, {'--bundled-preset': named['name']})
        push(d, 'apply-deck-b-off', 'Apply wallpaper')
        require(confirm_drop(d, owner.pid, saved, 3, 'live-deck-b-off', named, None, dual) == first,
                'DECK_B off restarted the renderer')
        since = len(entries())
        choose_deck_b(d, 'enable-deck-b-live', 'Starter')
        preview('deck-b-restored-draft', since, {'--bundled-preset': named['name'], **deck_b})
        push(d, 'apply-deck-b-restored', 'Apply wallpaper')
        require(confirm_drop(d, owner.pid, saved, 4, 'live-deck-b-restored', named, lotus, dual) == first,
                'DECK_B starter restarted the renderer')
        prior = saved.read_bytes()

        since = len(entries())
        push(d, 'choose-dna-mashup', 'DNA Mashup')
        preview('initial-mashup', since, {'--mashup-seed': '0', **deck_b})
        since = len(entries())
        push(d, 'new-mashup', 'New Mashup')
        mashup = {'--mashup-seed': '1', **deck_b}
        preview('rerolled-mashup', since, mashup)
        # The renderer's larger catalog can make OCR join the two buttons.
        package['click_scene_widget'](d, 'export-mashup', ['export', 'milk'])
        out = profile / 'mashups/mashup-1.milk'
        exported = until('exported mashup is a preset', lambda: out.read_bytes() if out.is_file() else None)
        require(b'[preset00]' in exported and len(exported) > 200, 'empty or invalid .milk export')
        # Move away from the export button so its hover help does not cover the notice.
        F['wire'](d, 5, 1, 0, 30, 70, 1920, 800)
        F['wire'](d, 5, 4)
        S['status'](d, 'export-mashup-status', 'Exported mashup-1.milk')
        (d.logs / out.name).write_bytes(exported)

        package['scroll_details'](d, 2)
        for display, expected in [('Radial Split', 'radial-split'), ('Beat Crossfade', 'beat-crossfade'),
                                  ('Spiral Wipe', 'spiral-wipe')]:
            since = len(entries())
            push(d, f'drop-blend-{expected}', display)
            preview(expected, since, mashup, {'--blend-mode': expected})
        # Keep the Mirror row below the pane's clipped top edge.
        package['scroll_details'](d, 2)
        push(d, 'mirror-quad', 'Quad')
        pipes['type_field_below'](d, 'bloom-field', 'Bloom', '0.6')
        preview('bloom and mirror flags', 0, mashup, {'--bloom': '0.6', '--mirror': 'quad'})
        require(saved.read_bytes() == prior and not gone(first),
                'reroll changed the confirmed wallpaper before Apply')
        push(d, 'apply-rerolled-mashup', 'Apply wallpaper')
        second = confirm_drop(d, owner.pid, saved, 5, 'rerolled-mashup',
                              {'kind': 'mashup', 'seed': '1'}, lotus, mashup)
        fx = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
        require((fx['blend_mode'], fx['mirror'], fx['bloom']) == ('spiral-wipe', 'quad', 0.6), str(fx))
        require(gone(first), 'the old dual-deck renderer survived Apply')
        launch = child_of(owner.pid, d.args.drop, '--status-fd')
        require(launch is not None and '--live-control' in launch[2], 'upgraded renderer has no live control')
        pipes['type_field_below'](d, 'vignette-field', 'Vignette', '0.42')
        pipes['type_field_below'](d, 'chromatic-field', 'Chromatic', '0.23')
        preview('vignette and chromatic flags', 0, mashup, {'--vignette': '0.42', '--chromatic': '0.23'})
        push(d, 'apply-live-fx', 'Apply wallpaper')
        same = confirm_drop(d, owner.pid, saved, 6, 'live-fx', {'kind': 'mashup', 'seed': '1'}, lotus, mashup)
        post_fx = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
        require(same == second and (post_fx['vignette'], post_fx['chromatic']) == (0.42, 0.23),
                'FX changed PID or did not save the exact values')
        package['scroll_details'](d, -10)
        push(d, 'reroll-live-mashup', 'New Mashup')
        preview('second live mashup seed', 0, {**deck_b, '--mashup-seed': '2'})
        push(d, 'apply-live-mashup', 'Apply wallpaper')
        # /proc still shows the original startup seed; the saved seed and
        # unchanged PID demonstrate that Apply used the live protocol.
        same = confirm_drop(d, owner.pid, saved, 7, 'live-mashup', {'kind': 'mashup', 'seed': '2'}, lotus, mashup)
        require(same == second and not gone(second), 'rerolled mashup restarted the child')
        receipt(d, 'live FX and MASHUP kept the exact renderer PID', pid=second, revisions=[5, 6, 7])
        package['scroll_details'](d, 2)
        for revision, (label, mode) in enumerate([
            ('Luma Mask', 'luma-mask'), ('Kaleido Merge', 'kaleido-merge'),
            ('Wave Wipe', 'wave-wipe'), ('Ring Burst', 'ring-burst'),
        ], 8):
            since = len(entries())
            push(d, 'round6-blend-' + mode, label)
            preview(mode, since, {**deck_b, '--mashup-seed': '2'}, {'--blend-mode': mode})
            push(d, 'round6-apply-' + mode, 'Apply wallpaper')
            same = confirm_drop(d, owner.pid, saved, revision, mode,
                                {'kind': 'mashup', 'seed': '2'}, lotus, mashup)
            settings = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
            require(same == second and settings['blend_mode'] == mode
                    and settings['vignette'] == .42,
                    'BLEND restarted playback, saved the wrong mode, or reset FX')
        animated(d, 'round6-ring-burst')
        push(d, 'quit-starter-browser', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=5) == 0 and gone(second), 'Quit left the mashup running')
        assert_current('Quit in the Mashup browser', None)
        F['pixels'](d, 'bare-after-browser-quit', F['PEER'], bare)
        return [owner.pid, first, second, *(row['pid'] for row in entries())]


def quit_target(d):
    def locate():
        for threshold, enlarge in ((False, False), (True, False), (False, True)):
            for line in F['read_ui'](d, 'quit-control-before-stall', threshold, enlarge):
                words = [word['text'].strip('.,:;|[]()').casefold() for word in line]
                for i in range(len(words) - 2):
                    if words[i:i + 3] == ['quit', 'papertoy', 'desktop']:
                        first, last = line[i], line[i + 2]
                        return ((int(first['left']) + int(last['left']) + int(last['width'])) // 2,
                                int(first['top']) + int(first['height']) // 2)
    return until('rendered Quit button before starting the stalled export', locate)


def stalled_quit(d, cli, extra, bare):
    marker = d.root / 'stalled-preview.txt'
    stall = d.root / 'stall-paperdrop-preview-now'
    stub = d.root / 'stall-paperdrop-preview'
    old = str(d.args.older_drop or d.args.drop)
    old_rejected = d.root / 'older-drop-rejected-control'
    reject_live = (f'    os.execv({old!r}, [{old!r}, *args])\n' if d.args.older_drop else '    sys.exit(2)\n')
    stub.write_text(f'#!{sys.executable}\n'
                    'import os, pathlib, signal, sys\n'
                    'args = sys.argv[1:]\n'
                    'if args[0].startswith("--list-bundled-presets"): sys.exit(2)\n'  # Older CLI behavior.
                    'if "--preview-live" in args:\n' + reject_live +
                    'if "--status-fd" in args: args += ["--fps", "15"]\n'
                    f'if "--status-fd" in args:\n'
                    f'    if "--live-control" in args: pathlib.Path({str(old_rejected)!r}).touch()\n'
                    + ('    if "--live-control" in args: sys.exit(2)\n' if d.args.older_drop is None else '') +
                    f'    os.execv({old!r}, [{old!r}, *args])\n'
                    f'if not pathlib.Path({str(stall)!r}).exists():\n'
                    f'    os.execv({old!r}, [{old!r}, *args])\n'
                    'assert "--export-still-png" in args and "--test-beat" in args\n'
                    'assert all(x not in args for x in ("--audio", "--audio-source"))\n'
                    'assert all(e not in os.environ for e in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"))\n'
                    'png = pathlib.Path(args[args.index("--export-still-png") + 1])\n'
                    'png.write_bytes(b"incomplete")\n'
                    'signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
                    f'pathlib.Path({str(marker)!r}).write_text(f"{{os.getpid()}}\\n{{png}}\\n")\n'
                    'signal.pause()\n')
    stub.chmod(0o700)
    profile = d.root / 'stalled-profile'
    with d.process('stalled-settings', cli, '--drop-renderer', stub, '--output', F['PEER'],
                   '--profile-dir', profile, extra=extra, service=False) as owner:
        settings_window(d, owner)
        push(d, 'select-live-before-stall', 'MilkDrop')
        S['status'](d, 'older-drop-fallback-ready', 'Preview ready')
        receipt(d, 'legacy PaperDrop PNG fallback', engine=old, controller=owner.pid)
        push(d, 'choose-pick-starter-with-older-cli', 'Pick Starter')
        S['status'](d, 'older-cli-starter-list-fallback', 'No starter list available')
        push(d, 'return-to-all-starters-with-older-cli', 'All Starters')
        push(d, 'apply-live-before-stall', 'Apply wallpaper')
        live = confirm_drop(d, owner.pid, profile / 'launcher.toml', 1, 'concurrent-live', engine_bin=Path(old))
        child = child_of(owner.pid, Path(old), '--status-fd')
        require(old_rejected.exists() and '--live-control' not in child[2], 'legacy live-control retry was not exercised')
        receipt(d, 'legacy PaperDrop live-control rejection and launch fallback', engine=old, pid=live)
        quit_at = quit_target(d)
        rect = F['window'](d, owner.pid)['rect']
        # Start the deliberately stalled export only once a live renderer is
        # confirmed. Otherwise OCR and rendering could consume its deadline.
        push(d, 'leave-drop-before-stall', 'Local')
        stall.touch()
        push(d, 'select-stalled-drop', 'MilkDrop')

        def started():
            with contextlib.suppress(FileNotFoundError, ValueError):
                pid, path = marker.read_text().splitlines()
                return int(pid), Path(path)
        child, png = until('stalled export owns an incomplete PNG', started)
        require(child in package['direct'](owner.pid) and png.is_file(), 'export not owned by Settings')
        require(png.is_relative_to(d.root / 'tmp'), f'export escaped private TMPDIR: {png}')
        require(not gone(live) and not gone(child), 'both children must be live before Quit')
        require(F['window'](d, owner.pid)['rect'] == rect, 'window moved after locating Quit')
        F['click'](d, *quit_at)
        receipt(d, 'quit-while-both-children-live', control='Quit Papertoy Desktop', click=quit_at)
        require(owner.wait(timeout=5) == 0 and gone(live) and gone(child) and not png.parent.exists(),
                'Quit did not reap both children and remove temporary PNG before exit')
        F['pixels'](d, 'bare-after-stalled-quit', F['PEER'], bare)
        receipt(d, 'stalled export and real live renderer reaped before Quit finished',
                controller=owner.pid, preview=child, live=live, png=str(png))
        return [owner.pid, child, live]


def stalled_mashup_quit(d, cli, extra):
    marker = d.root / 'stalled-mashup.json'
    stub = d.root / 'stall-mashup-export'
    profile = d.root / 'stalled-mashup-profile'
    stub.write_text(f'#!{sys.executable}\n'
                    'import json, os, pathlib, signal, sys, time\n'
                    'args = sys.argv[1:]\n'
                    'if "--export-mashup" in args:\n'
                    '    assert "--status-fd" not in args and "--preview-live" not in args\n'
                    '    assert all(e not in os.environ for e in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"))\n'
                    '    path = pathlib.Path(args[args.index("--export-mashup") + 1])\n'
                    '    path.write_bytes(b"partial mashup")\n'
                    '    signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
                    f'    pathlib.Path({str(marker)!r}).write_text(json.dumps([os.getpid(), str(path), time.monotonic()]))\n'
                    '    signal.pause()\n'
                    f'os.execv({str(d.args.drop)!r}, [{str(d.args.drop)!r}, *args])\n')
    stub.chmod(0o700)
    with d.process('stalled-mashup-settings', cli, '--drop-renderer', stub,
                   '--profile-dir', profile, extra=extra, service=False) as owner:
        settings_window(d, owner)
        push(d, 'select-milkdrop-for-stalled-mashup', 'MilkDrop')
        push(d, 'select-stalled-mashup', 'DNA Mashup')
        quit_at = quit_target(d)
        rect = F['window'](d, owner.pid)['rect']
        push(d, 'start-stalled-mashup', 'Export .milk')

        def started():
            with contextlib.suppress(FileNotFoundError, ValueError):
                return json.loads(marker.read_text())

        child, output, clock = until('stalled child created a partial .milk', started)
        staged = Path(output)
        mashups = profile / 'mashups'
        require(staged.parent.parent == mashups and staged.read_bytes() == b'partial mashup',
                f'missing partial export in the staging directory: {staged}')
        require(child in package['direct'](owner.pid) and F['live'](child), 'export not owned by Settings')
        require(F['window'](d, owner.pid)['rect'] == rect, 'window moved after locating Quit')
        F['click'](d, *quit_at)
        require(owner.wait(timeout=4) == 0 and time.monotonic() - clock < 5,
                'Quit did not finish before the export timeout')
        require(gone(child) and not staged.parent.exists() and not list(mashups.iterdir()),
                'Quit left the child, staging directory, or a published partial export')
        receipt(d, 'stalled .milk export reaped and staging removed before fixture teardown',
                controller=owner.pid, child=child, staging=str(staged.parent),
                elapsed=round(time.monotonic() - clock, 3))
        return [owner.pid, child]


def live_capture(d, cli, extra, *, decks=False):
    # Reopen the exact snapshot from the silent journey, changing only the
    # audio source. Verify that the recorder and both port links survive Apply.
    label = 'drop-decks-capture' if decks else 'drop-mashup-capture'
    profile = d.root / (label + '-profile')
    profile.mkdir(mode=0o700)
    saved = profile / 'launcher.toml'
    source = (d.logs / ('live-deck-b-restored.toml' if decks else 'live-mashup.toml')).read_text()
    require(source.count('audio = "off"') == 1, 'expected a silent starter snapshot')
    saved.write_text(source.replace('audio = "off"', 'audio = "system-playback"'))
    saved.chmod(0o600)
    base = tomllib.loads(saved.read_text())['revision']
    monitor = A['A'] + ':monitor'
    with A['watch'](d, label, [monitor]):
        with d.process(label, cli, '--drop-renderer', d.args.drop, '--profile-dir', profile,
                       extra=extra, service=False) as app:
            settings_window(d, app)
            push(d, label + '-apply', 'Apply wallpaper')
            A['linked'](d, monitor)
            pid, _, argv = until('capturing MilkDrop', lambda: child_of(app.pid, d.args.drop, '--status-fd'))
            require('--live-control' in argv and argv[argv.index('--audio-source') + 1] == 'desktop', str(argv))
            until('capture wallpaper committed', lambda: tomllib.loads(saved.read_text())['revision'] == base + 1)
            S['status'](d, label + '-first-confirmed', 'Confirmed MilkDrop')
            animated(d, label + '-before')

            def capture_identity():
                graph = json.loads(d.run('pw-dump'))
                nodes = {row['id']: row['info']['props'] for row in graph
                         if row.get('info', {}).get('props', {}).get('media.class') == 'Stream/Input/Audio'}
                require(len(nodes) == 1, f'wrong capture nodes: {list(nodes)}')
                id_, props = next(iter(nodes.items()))
                links = sorted(row['info']['props']['object.serial'] for row in graph
                               if row.get('info', {}).get('input-node-id') == id_)
                require(len(links) == 2, f'expected stable stereo links: {links}')
                return props['object.serial'], links

            before = capture_identity()
            if decks:
                push(d, 'capture-pick-aurora', 'Aurora Warp')
                push(d, 'capture-apply-deck-a', 'Apply wallpaper')
                until('live capturing Deck A committed', lambda: tomllib.loads(saved.read_text())['revision'] == base + 2)
                snap = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
                require(snap['preset']['name'] == '10-aurora-warp.milk' and snap['audio'] == 'system-playback', str(snap))
                require(child_of(app.pid, d.args.drop, '--status-fd')[0] == pid and capture_identity() == before,
                        'PRESET replaced the renderer, recorder, or stereo links')
                choose_deck_b(d, 'capture-disable-deck-b', 'Off')
                push(d, 'capture-apply-deck-b', 'Apply wallpaper')
                until('live capturing Deck B committed', lambda: tomllib.loads(saved.read_text())['revision'] == base + 3)
                snap = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
                require('deck_b_bundled' not in snap and snap['audio'] == 'system-playback', str(snap))
                require(child_of(app.pid, d.args.drop, '--status-fd')[0] == pid and capture_identity() == before,
                        'DECK_B replaced the renderer, recorder, or stereo links')
                animated(d, label + '-after')
                receipt(d, 'PRESET and DECK_B kept the same PipeWire stream and links', pid=pid, capture=before)
                push(d, label + '-quit', 'Quit Papertoy Desktop')
                require(app.wait(timeout=6) == 0 and gone(pid), 'Quit left the capture renderer running')
                return [app.pid, pid]
            push(d, 'reroll-capturing-mashup', 'New Mashup')
            until('new seed in the silent preview', lambda: any(
                preset_sources(argv).get('--mashup-seed') == '3'
                for _, _, argv in pipes['headless_previews'](app.pid, d.args.drop)))
            push(d, 'apply-capturing-live-reroll', 'Apply wallpaper')
            until('live capturing mashup committed', lambda: tomllib.loads(saved.read_text())['revision'] == base + 2)
            snap = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
            require(snap['preset']['seed'] == '3' and snap['audio'] == 'system-playback', str(snap))
            require(child_of(app.pid, d.args.drop, '--status-fd')[0] == pid and capture_identity() == before,
                    'live MASHUP restarted the renderer, recorder, or stereo links')
            animated(d, 'capture-after-live-mashup')
            receipt(d, 'live MASHUP kept the same PipeWire stream and links', pid=pid, capture=before)
            push(d, 'quit-live-capture', 'Quit Papertoy Desktop')
            require(app.wait(timeout=6) == 0 and gone(pid), 'Quit left the capture renderer running')
    return [app.pid, pid]


def exercise(d, stack):
    F['start'](d, stack)
    d.env['LP_NUM_THREADS'] = '2'  # Avoid starving OCR with software rendering on a busy test host.
    # PipeWire ships the synthetic SPA source but may not enable its mapping.
    # Configure it only in the fixture's disposable XDG_CONFIG_HOME.
    source_config = d.config / 'pipewire/pipewire.conf.d'
    source_config.mkdir(parents=True)
    (source_config / '10-test-source.conf').write_text(
        'context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }\n')
    A['private_audio'](d, stack)
    cli = d.args.package / 'bin/papertoy-desktop'
    saved = d.config / 'papertoy/launcher.toml'
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    (library / 'Magenta.glsl').write_bytes((S['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes())
    extra = F['renderer_env'](d)
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    flags = ['--drop-renderer', d.args.drop, '--output', F['PEER']]
    if d.args.pipes:
        flags += ['--pipes-renderer', d.args.pipes]
    bare = F['pixels'](d, 'bare', F['PEER'])
    stopped = []
    with A['watch'](d, 'drop-silent', silent=True):
        if d.args.r7:
            stopped.extend(cycle_wallpaper(d, cli, extra))
        still = d.logs / 'external-preview.png'
        still_env = {**d.env, **extra}
        still_env.pop('WAYLAND_DISPLAY')
        subprocess.run([d.args.drop, '--export-still-png', still, '--width', '384', '--height', '216',
                        '--frames', '20', '--test-beat'], stdin=subprocess.DEVNULL, env=still_env,
                       cwd=d.cwd, check=True, timeout=8)
        data = still.read_bytes()
        require(data[:8] == b'\x89PNG\r\n\x1a\n' and struct.unpack('>II', data[16:24]) == (384, 216),
                'external export was not a 384×216 PNG')
        stopped.extend(browse_and_mashup(d, cli, extra, bare))

        # Explicit CLI still wins with environment set to an empty string.
        with d.process('settings', cli, *flags, extra={**extra, 'RUNEPAPER_DROP_ENGINE': ''}, service=False) as owner:
            stopped.append(owner.pid)
            settings_window(d, owner)
            push(d, 'select-milkdrop', 'MilkDrop')
            preview, _, _ = until('owned MilkDrop preview', lambda: child_of(owner.pid, d.args.drop, '--preview-live'))
            pipes['preview_animation'](d, 'milkdrop-silent-preview-frames')
            pipes['assert_active_preview'](d, 'MilkDrop before Apply', owner.pid, d.args.drop, preview)
            require(not child_of(owner.pid, d.args.drop, '--status-fd') and not saved.exists(),
                    'preview started a wallpaper or saved a profile')
            require(not any((d.root / 'tmp').glob('*/still.png')), 'still preview left a temporary PNG')
            F['pixels'](d, 'preview-did-not-start-wallpaper', F['PEER'], bare)
            receipt(d, 'animated synthetic preview did not start playback or save a profile')

            revision = 1
            def apply(label):
                push(d, label, 'Apply wallpaper')
                pid = confirm_drop(d, owner.pid, saved, revision, label)
                stopped.append(pid)
                return pid

            first = apply('drop-from-idle')
            push(d, 'switch-local', 'Local')
            until('MilkDrop preview reaped on leaving the tab', lambda: gone(preview))
            pipes['assert_active_preview'](d, 'leaving MilkDrop', owner.pid, d.args.drop, None, [preview])
            push(d, 'select-magenta', 'Magenta')
            push(d, 'apply-glsl', 'Apply wallpaper')
            F['pixels'](d, 'glsl-wallpaper', F['PEER'], F['COLORS']['Magenta'])
            S['status'](d, 'glsl-saved', 'Confirmed Magenta')
            require(gone(first), 'MilkDrop child survived GLSL handoff')
            glsl, _, _ = until('owned PaperToy wallpaper', lambda: child_of(owner.pid, d.args.renderer))
            stopped.append(glsl)
            push(d, 'switch-from-glsl-to-drop', 'MilkDrop')
            revision += 2
            active = apply('drop-from-glsl')
            require(gone(glsl), 'GLSL child survived MilkDrop handoff')

            if d.args.pipes:
                # Also exercise the installed-engine shortcut from the new
                # Experimental workspace, not just the Wallpaper source row.
                push(d, 'open-engine-diagnostics', 'Experimental')
                push(d, 'switch-pipes', 'Open 3D Pipes')
                push(d, 'apply-pipes', 'Apply wallpaper')
                S['status'](d, 'pipes-saved', 'Confirmed 3D Pipes')
                native, exe, args = until('owned Pipes wallpaper', lambda: child_of(owner.pid, d.args.pipes, '--status-fd'))
                receipt(d, 'pipes-child', pid=native, executable=str(exe), argv=args)
                stopped.append(native)
                require(gone(active), 'MilkDrop child survived Pipes handoff')
                pipes['animation'](d, 'pipes-frames')
                push(d, 'switch-from-pipes-to-drop', 'MilkDrop')
                revision += 2
                active = apply('drop-from-pipes')
                require(gone(native), 'Pipes child survived returning to MilkDrop')

            push(d, 'pause-milkdrop', 'Pause wallpaper')
            until('paused Drop child reaped', lambda: gone(active))
            F['pixels'](d, 'bare-while-paused', F['PEER'], bare)
            revision += 1
            active = apply('drop-from-paused')
            raw = saved.read_bytes()
            push(d, 'quit-playing-drop', 'Quit Papertoy Desktop')
            require(owner.wait(timeout=5) == 0 and gone(active), 'Quit did not reap live paperdrop')
            F['pixels'](d, 'bare-after-quit', F['PEER'], bare)

        optional = d.root / 'optional-bin'
        optional.mkdir()
        (optional / 'paperdrop').symlink_to(d.args.drop)
        for label, discovery in [('no-paperdrop', {'PATH': str(d.cwd)}),
                                 ('empty-drop-engine', {'PATH': str(optional), 'RUNEPAPER_DROP_ENGINE': ''})]:
            with contextlib.ExitStack() as reads:
                unchanged = S['no_writes'](saved.parent, reads)
                with d.process(label, cli, extra={**extra, **discovery}, service=False) as owner:
                    stopped.append(owner.pid)
                    settings_window(d, owner)
                    S['status'](d, label + '-notice', 'external paperdrop executable')
                    lines = F['read_ui'](d, label + '-hidden-switcher', enlarge=True)
                    require(all(' '.join(w['text'].casefold() for w in line).strip() != 'milkdrop'
                                for line in lines), 'missing binary still offered as a source')
                    require(not child_of(owner.pid, d.args.drop) and saved.read_bytes() == raw,
                            'missing engine started playback or changed the saved profile')
                    push(d, label + '-quit', 'Quit Papertoy Desktop')
                    require(owner.wait(timeout=5) == 0, 'missing engine made Quit fail')
                unchanged()
                receipt(d, label + '-read-only', bytes=len(raw), digest=hashlib.sha256(raw).hexdigest())
        stopped.extend(stalled_quit(d, cli, extra, bare))
        stopped.extend(stalled_mashup_quit(d, cli, extra))
    stopped.extend(live_capture(d, cli, extra))
    stopped.extend(live_capture(d, cli, extra, decks=True))
    return stopped


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'drop', 'pipes', 'renderer', 'egl-vendor', 'vulkan-icd'):
        p.add_argument('--' + key, type=lambda value: Path(value).resolve(strict=True),
                       required=key in ('package', 'drop', 'renderer'))
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--older-drop', type=lambda value: Path(value).resolve(strict=True))
    p.add_argument('--r7', action='store_true', help='exercise PaperDrop 9791650 cycling')
    args = p.parse_args()
    args.with_tray = False
    logs = args.evidence.resolve()
    logs.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-drop-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        d = F['Desktop'](Path(root), logs, args)
        stopped = exercise(d, stack) + [p.pid for p in d.children.values()]
    F['SHARED']['checkpoint']()
    require(not any(map(F['live'], stopped)) and not Path(root).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: external MilkDrop package', stopped=stopped, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
