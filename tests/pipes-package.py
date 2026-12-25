#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Drive the packaged Settings and an independently built paperpipes on private Sway."""
import argparse
import contextlib
import ctypes
import hashlib
import json
import os
from pathlib import Path
import runpy
import signal
import struct
import subprocess
import sys
import tempfile
import time
import tomllib

package = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F, S = package['F'], package['S']
until, require, push, receipt = (F[k] for k in ('until', 'require', 'push', 'receipt'))


def engine_children(owner, bin_):
    executables = {bin_, bin_.with_name(f'.{bin_.name}-wrapped')}
    for pid in package['direct'](owner):
        proc = Path('/proc', str(pid))
        with contextlib.suppress(FileNotFoundError, ProcessLookupError):
            exe = (proc / 'exe').resolve(strict=True)
            if exe in executables:
                args = (proc / 'cmdline').read_bytes().rstrip(b'\0').split(b'\0')
                yield pid, exe, list(map(os.fsdecode, args))


def headless_previews(owner, bin_):
    return [row for row in engine_children(owner, bin_)
            if {'--preview-live', '--export-still-png'}.intersection(row[2])]


def assert_active_preview(d, label, owner, bin_, active, superseded=()):
    rows = headless_previews(owner, bin_)
    require([row[0] for row in rows] == ([] if active is None else [active]),
            f'{label}: expected only preview {active}; found {rows}')
    stale = sorted(pid for pid in set(superseded) - {active} if Path('/proc', str(pid)).exists())
    require(not stale, f'{label}: superseded preview PIDs were not reaped: {stale}')
    receipt(d, label + ': preview ownership', active=active, superseded=sorted(set(superseded) - {active}))


def pipe_child(d, owner, flag='--status-fd'):

    def find():
        return next((row for row in engine_children(owner, d.args.pipes) if flag in row[2]), None)
    return find


def preview_animation(d, label):
    rect = F['window'](d)['rect']
    # Read only the shader surface, not the cursor, emblem, or scrolling text.
    x, y, width, height = rect['x'] + 359, rect['y'] + 135, 150, 70
    previous = None
    def changed():
        nonlocal previous
        stride, _, data, ppm = F['frame'](d, F['TARGET'])
        rgb = b''.join(data[(r*stride+x)*3:(r*stride+x+width)*3] for r in range(y, y+height))
        if len(set(rgb)) <= 20:
            return
        if previous is not None and sum(a != b for a, b in zip(previous, rgb)) > 100:
            (d.logs / f'{label}.ppm').write_bytes(ppm)
            return [hashlib.sha256(frame).hexdigest() for frame in (previous, rgb)]
        previous = rgb
    receipt(d, label, frames=until('two different frames inside Settings preview', changed), crop=[x,y,width,height])


def type_field_below(d, label, words, value, *, offset=25, sidebar=False):
    def locate():
        rect = F['window'](d)['rect']
        # Read the sidebar without the moving shader preview beside it.
        crop = (rect['x'], rect['y'], min(310, rect['width']), rect['height'])
        options = {'crop': crop} if sidebar else {}
        for line in F['read_ui'](d, label, enlarge=True, **options):
            for i, word in enumerate(line):
                if ' '.join(w['text'] for w in line[i:]).casefold().startswith(words.casefold()):
                    return int(word['left']) + 12, int(word['top']) + offset
    def settled():
        first = locate()
        if first is not None:
            time.sleep(.35)
            second = locate()
            if second is not None and all(abs(a - b) <= 2 for a, b in zip(first, second)):
                return second
    x, y = until(f'visible settled field label {words}', settled)
    F['click'](d, x, y)
    package['ctrl_key'](d, 'a')
    d.run('wtype', '-s', '150', '-d', '70', value, '-s', '100')
    receipt(d, label, value=value, click=[x,y])


PUBLISHED_STYLE = {'--joints': 'crystal', '--camera': 'orbit',
                   '--camera-speed': '1.5', '--pipe-radius': '1.25'}
PUBLISHED_FLAGS = {'--glow'}


def edit_published_style(d, label, *, reset=False):
    package['scroll_details'](d, -30, sidebar=True)
    r7 = getattr(d.args, 'r7', False)
    joints = 'Gear' if r7 else 'Crystal'
    push(d, label + '-joints', 'Teapot' if reset else joints)
    package['scroll_details'](d, 10, sidebar=True)
    package['click_scene_widget'](d, label + '-glow', ['glow'])
    type_field_below(d, label + '-camera-speed', 'Camera speed', '1' if reset else '1.5', sidebar=True)
    type_field_below(d, label + '-radius', 'Pipe radius', '1' if reset else '1.25', sidebar=True)
    if r7:
        type_field_below(d, label + '-pulse', 'Energy pulse', '0' if reset else '1.2', sidebar=True)


def legacy_preview(d, cli, extra, bare):
    old = d.args.older_pipes or d.args.pipes
    stub = d.root / 'older-pipes-cli'
    marker = d.root / 'old-live-rejected'
    control_marker = d.root / 'old-control-rejected'
    if d.args.older_pipes:
        renderer = old
    else:
        stub.write_text(f'#!{sys.executable}\nimport os, pathlib, sys\n'
                        'if "--preview-live" in sys.argv:\n'
                        f'    pathlib.Path({str(marker)!r}).touch()\n'
                        '    sys.exit(2)\n'
                        'if "--live-control" in sys.argv:\n'
                        f'    pathlib.Path({str(control_marker)!r}).touch()\n'
                        '    sys.exit(2)\n'
                        f'os.execv({str(old)!r}, [{str(old)!r}, *sys.argv[1:]])\n')
        stub.chmod(0o700)
        renderer = stub
    profile = d.root / 'older-pipes-profile'
    with d.process('older-pipes-settings', cli, '--pipes-renderer', renderer, '--profile-dir', profile, '--output', F['PEER'],
                   extra=extra, service=False) as owner:
        F['window'](d, owner.pid)
        push(d, 'select-pipes-for-older-cli', '3D Pipes')
        S['status'](d, 'older-pipes-fallback-ready', 'Preview ready')
        require((d.args.older_pipes or marker.exists()) and not (profile / 'launcher.toml').exists(),
                'legacy fallback wrote a profile or bypassed the legacy renderer')
        receipt(d, 'legacy Pipes PNG fallback', engine=str(old), controller=owner.pid)
        F['pixels'](d, 'older-pipes-preview-kept-wallpaper', F['PEER'], bare)
        push(d, 'apply-older-pipes-defaults', 'Apply wallpaper')
        pid, _, argv = until('owned legacy Pipes wallpaper', lambda: next(
            (child for child in engine_children(owner.pid, old) if '--status-fd' in child[2]), None))
        require((d.args.older_pipes or control_marker.exists()) and
                not {'--camera', '--camera-speed', '--pipe-radius', '--glow', '--finish',
                     '--audio', '--audio-source', '--live-control'}.intersection(argv), str(argv))
        S['status'](d, 'older-pipes-confirmed', 'Confirmed 3D Pipes')
        animation(d, 'legacy-defaults-wallpaper-frames')
        receipt(d, 'legacy Pipes wallpaper omitted new default flags', pid=pid, argv=argv)
        push(d, 'quit-older-pipes', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=5) == 0, 'older Pipes fixture did not quit')
        return [owner.pid, pid]


def animation(d, label):
    last = None

    def changed():
        nonlocal last
        _, _, pixels, ppm = F['frame'](d, F['PEER'])
        if len(set(pixels)) > 32 and max(pixels) > 80:
            digest = hashlib.sha256(pixels).hexdigest()
            if last is None:
                last = digest
            elif last != digest:
                (d.logs / (label + '.ppm')).write_bytes(ppm)
                return [last, digest]
    receipt(d, label, output=F['PEER'], frames=until('two different Pipes frames', changed))


def quit_stalled_preview(d, cli, extra, mode):
    marker = d.root / f'stalled-{mode}.pid'
    rejected = d.root / f'rejected-live-for-{mode}'
    mock = d.root / f'stalled-{mode}-paperpipes'
    flag = '--export-still-png' if mode == 'png' else '--preview-live'
    partial = b'\x89PNG\r\n\x1a\n' if mode == 'png' else b'paperpipes-live/1 384 216 rgba8\n\x00\x00\x00\xff'
    mock.write_text(f'#!{sys.executable}\n'
                    'import os, signal, sys\n'
                    'from pathlib import Path\n'
                    f'if {mode!r} == "png" and "--preview-live" in sys.argv:\n'
                    f'    Path({str(rejected)!r}).touch()\n'
                    '    sys.exit(2)\n'
                    f'assert {flag!r} in sys.argv\n'
                    'assert "--status-fd" not in sys.argv\n'
                    'assert all(name not in os.environ for name in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"))\n'
                    f'os.write(1, {partial!r})\n'
                    'signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
                    f'Path({str(marker)!r}).write_text(str(os.getpid()))\n'
                    'signal.pause()\n')
    mock.chmod(0o700)
    with d.process(f'stalled-{mode}-settings', cli, '--pipes-renderer', mock,
                   '--profile-dir', d.root / f'stalled-{mode}-profile', extra=extra, service=False) as owner:
        F['window'](d, owner.pid)
        push(d, f'select-stalled-{mode}', '3D Pipes')
        def started():
            with contextlib.suppress(FileNotFoundError, ValueError):
                return int(marker.read_text())
        child = until('stalled preview (ignoring SIGTERM)', started)
        require(child in package['direct'](owner.pid) and F['live'](child), 'preview not owned by Settings')
        require(rejected.exists() == (mode == 'png'), 'wrong preview path exercised')
        push(d, f'quit-stalled-{mode}', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=5) == 0, 'Quit failed with a stalled preview')
        # Check before the fixture has a chance to kill/reap orphans.
        require(not Path('/proc', str(child)).exists(), 'Quit left an unreaped preview child')
        receipt(d, f'stalled {mode} preview reaped before fixture teardown', controller=owner.pid, child=child)
        return [owner.pid, child]


def microphone_resume(d, stack, cli, extra, saved):
    A = package['A']
    A['private_audio'](d, stack, virtual_sources=True)
    profile = d.root / 'pipes-microphone-profile'
    profile.mkdir(mode=0o700)
    snapshot = profile / 'launcher.toml'
    previous = saved.read_text()
    require(previous.count('kind = "pipes"') == 1, 'expected a confirmed Pipes snapshot')
    snapshot.write_text(previous.replace('kind = "pipes"', 'kind = "pipes"\naudio = "microphone"'))
    snapshot.chmod(0o600)
    raw = snapshot.read_bytes()

    def streams():
        return [n['id'] for n in json.loads(d.run('pw-dump'))
                if n.get('info', {}).get('props', {}).get('media.class') == 'Stream/Input/Audio']

    with d.process('pipes-microphone', cli, '--pipes-renderer', d.args.pipes,
                   '--profile-dir', profile, extra=extra, service=False) as owner:
        F['window'](d, owner.pid)
        find_pipes = pipe_child(d, owner.pid)
        with A['watch'](d, 'pipes-mic-awaiting-consent', silent=True):
            pid, _, argv = until('saved microphone draft previews silently', pipe_child(d, owner.pid, '--preview-live'))
            require(not {'--audio', '--audio-source', '--status-fd'}.intersection(argv), str(argv))
            S['status'](d, 'pipes-saved-mic-notice', 'requests microphone capture')
            require(not find_pipes() and not streams(), 'restoring Settings opened a microphone')
            package['scroll_details'](d, 14, sidebar=True)
            push(d, 'pipes-draft-system', 'System playback')
            push(d, 'pipes-draft-mic', 'Microphone')
            push(d, 'pipes-mic-apply', 'Apply wallpaper')
            S['status'](d, 'pipes-mic-prompt', 'Allow microphone capture for this wallpaper')
            require(not find_pipes() and not streams() and snapshot.read_bytes() == raw,
                    'Resume started capture or saved before consent')

        def confirm():
            for line in F['read_ui'](d, 'pipes-mic-confirm', enlarge=True):
                words = [word['text'].strip().casefold() for word in line]
                if words[:2] == ['cancel', 'confirm'] and words[-1:] == ['apply']:
                    first, last = line[1], line[-1]
                    return ((int(first['left']) + int(last['left']) + int(last['width'])) // 2,
                            int(first['top']) + int(first['height']) // 2)

        with A['watch'](d, 'pipes-mic-one-shot', [A['MIC'] + ':capture']):
            F['click'](d, *until('rendered Pipes microphone confirmation', confirm))
            child, _, argv = until('consented Pipes wallpaper', find_pipes)
            require('--audio' in argv and argv[argv.index('--audio-source') + 1] == 'mic', str(argv))
            A['linked'](d, A['MIC'] + ':capture')
            require(len(streams()) == 1, 'expected exactly one microphone stream')
            S['status'](d, 'pipes-mic-running', 'Confirmed 3D Pipes')
            confirmed = snapshot.read_bytes()
            expected = tomllib.loads(raw.decode())
            expected['revision'] += 1
            require(tomllib.loads(confirmed.decode()) == expected, 'Apply changed the saved microphone intent')
            animation(d, 'pipes-mic-wallpaper-frames')
            ids = streams()
            package['scroll_details'](d, -14, sidebar=True)
            push(d, 'pipes-mic-joints', 'Mixed')
            push(d, 'pipes-mic-style-apply', 'Apply wallpaper')
            until('microphone style saved', lambda: tomllib.loads(snapshot.read_text())['revision'] == expected['revision'] + 1)
            require(find_pipes()[0] == child and streams() == ids, 'STYLE replaced the Pipes microphone stream')
            confirmed = snapshot.read_bytes()
            require(tomllib.loads(confirmed.decode())['last_confirmed']['engine']['joints'] == 'mixed', 'wrong saved joints')
            receipt(d, 'STYLE preserved the renderer and microphone stream IDs', pid=child, streams=ids)
            push(d, 'pipes-mic-stop', 'Stop microphone & pause wallpaper')
            until('Pipes microphone stopped', lambda: not find_pipes() and not streams())
            push(d, 'pipes-mic-resume-again', 'Resume wallpaper')
            S['status'](d, 'pipes-mic-fresh-prompt', 'Allow microphone capture for this wallpaper')
            require(not find_pipes() and not streams() and snapshot.read_bytes() == confirmed,
                    'Pause/Resume reused microphone consent or rewrote the profile')
            push(d, 'pipes-mic-quit', 'Quit Papertoy Desktop')
            require(owner.wait(timeout=6) == 0, 'could not quit with pending Pipes consent')
        return [owner.pid, pid, child]


def test(d, stack):
    F['start'](d, stack)
    d.env['LP_NUM_THREADS'] = '2'
    extra = F['renderer_env'](d)
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    cli = d.args.package / 'bin/papertoy-desktop'
    saved = d.config / 'papertoy/launcher.toml'
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    (library / 'Magenta.glsl').write_bytes((S['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes())
    bare = F['pixels'](d, 'bare', F['PEER'])
    still_env = {**d.env, **extra}
    still_env.pop('WAYLAND_DISPLAY')
    still = subprocess.run([d.args.pipes, '--theme', 'jade', '--joints', 'mixed', '--seed', '7',
                            '--freeze-at', '120', '--export-still-png', '384', '216'],
                           stdin=subprocess.DEVNULL, capture_output=True, env=still_env,
                           check=True, timeout=8).stdout
    require(still[:8] == b'\x89PNG\r\n\x1a\n' and struct.unpack('>II', still[16:24]) == (384, 216),
            'external still was not a 384x216 PNG')
    (d.logs / 'external-preview.png').write_bytes(still)

    with d.process('settings', cli, '--pipes-renderer', d.args.pipes,
                   '--output', F['PEER'], extra=extra, service=False) as owner:
        find_pipes = pipe_child(d, owner.pid)
        F['window'](d, owner.pid)
        push(d, 'select-pipes', '3D Pipes')
        preview = pipe_child(d, owner.pid, '--preview-live')
        def themed(theme):
            found = preview()
            if found and found[2][found[2].index('--theme') + 1] == theme:
                return found
        seen = set()
        def active_preview(label, match=preview):
            row = until(label, match)
            assert_active_preview(d, label, owner.pid, d.args.pipes, row[0], seen)
            seen.add(row[0])
            return row

        active_preview('Classic animated preview', lambda: themed('classic'))
        for theme in ('Jade', 'Cyber', 'Mono', 'Tokyo', 'Amber', 'Vapor', 'Aurora'):
            push(d, 'theme-' + theme.lower(), theme)
            active_preview(theme + ' animated preview', lambda: themed(theme.lower()))
        if d.args.r7:
            for theme in ('Catppuccin', 'Gruvbox', 'Dracula', 'Rose Pine'):
                push(d, 'theme-' + theme.lower(), theme)
                active_preview(theme + ' animated preview', lambda: themed(theme.lower().replace(' ', '')))
        push(d, 'theme-everforest', 'Everforest')
        ever = active_preview('Everforest animated preview', lambda: themed('everforest'))
        preview_animation(d, 'everforest-live-preview')
        push(d, 'theme-copper', 'Copper')
        copper = active_preview('Copper animated preview', lambda: themed('copper'))
        push(d, 'theme-nord', 'Nord')
        nord = active_preview('Nord animated preview', lambda: themed('nord'))
        preview_animation(d, 'nord-live-preview')
        push(d, 'theme-sunset', 'Sunset')
        sunset = active_preview('Sunset animated preview', lambda: themed('sunset'))
        push(d, 'joints-teapot', 'Teapot')
        type_field_below(d, 'pipes-speed', 'Speed', '1.5')
        type_field_below(d, 'pipes-count', 'Pipes (1', '4')
        package['scroll_details'](d, 4, sidebar=True)
        type_field_below(d, 'pipes-seed', 'Seed', '7')
        package['scroll_details'](d, 5, sidebar=True)
        push(d, 'camera-orbit', 'Orbit')
        push(d, 'finish-metallic', 'Metallic')
        def motion_preview():
            found = preview()
            if found and '--audio' not in found[2] and all(k in found[2] and found[2][found[2].index(k) + 1] == v for k, v in
                             [('--camera', 'orbit'), ('--finish', 'metallic'), ('--speed', '1.5'), ('--pipe-count', '4'), ('--seed', '7')]):
                return found
        motion = active_preview('live preview with all motion options', motion_preview)
        receipt(d, 'live preview motion options', pid=motion[0], argv=motion[2])
        preview_animation(d, 'sunset-orbit-metallic-live-preview')
        assert_active_preview(d, 'before applying Pipes', owner.pid, d.args.pipes, motion[0], seen)
        require(not find_pipes() and not saved.exists(), 'preview started live playback or saved a profile')
        F['pixels'](d, 'still-did-not-start-wallpaper', F['PEER'], bare)

        def apply_pipes(label):
            push(d, label, 'Apply wallpaper')
            pid, exe, args = until('owned external paperpipes wallpaper', find_pipes)
            receipt(d, label + '-child', pid=pid, exe=str(exe), argv=args)
            require(args[args.index('--theme') + 1] == 'sunset' and args[args.index('--joints') + 1] == 'teapot'
                    and '--live-control' in args
                    and args[args.index('--output') + 1] == F['PEER'] and '--export-still-png' not in args,
                    f'wrong live wallpaper flags: {args}')
            require(all(args[args.index(k)+1] == v for k, v in
                        [('--camera', 'orbit'), ('--finish', 'metallic'), ('--speed', '1.5'), ('--pipe-count', '4'), ('--seed', '7')]), str(args))
            animation(d, label + '-frames')
            S['status'](d, label + '-saved', 'Confirmed 3D Pipes')
            p = tomllib.loads(saved.read_text())
            e = p['last_confirmed']['engine']
            require(e['kind'] == 'pipes' and e['theme'] == 'sunset' and e['joints'] == 'teapot'
                    and (e['camera'], e['finish']) == ('orbit', 'metallic') and 'audio' not in e, str(p))
            require((e['speed'], e['pipe_count'], e['seed']) == (1.5, 4, '7'), str(e))
            return pid

        first = apply_pipes('pipes-from-idle')
        stopped = [first, ever[0], copper[0], nord[0], sunset[0], motion[0]]
        package['scroll_details'](d, -8, sidebar=True)
        start_revision = tomllib.loads(saved.read_text())['revision']
        for offset, (label, value) in enumerate([('Mixed', 'mixed'), ('Teapot', 'teapot')], 1):
            push(d, 'live-joints-' + value, label)
            push(d, 'live-apply-' + value, 'Apply wallpaper')
            until('saved live Pipes joints', lambda: tomllib.loads(saved.read_text())['revision'] == start_revision + offset)
            doc = tomllib.loads(saved.read_text())
            require(find_pipes()[0] == first and doc['last_confirmed']['engine']['joints'] == value,
                    'STYLE restarted renderer or saved the wrong joints')
            animation(d, 'wallpaper-after-' + value)
        receipt(d, 'Teapot and Mixed STYLE kept the same wallpaper PID', pid=first, revisions=[start_revision + 1, start_revision + 2])
        for offset, (theme, wireframe) in enumerate([('Aurora', True), ('Sunset', False)], 3):
            push(d, 'live-theme-' + theme.lower(), theme)
            package['scroll_details'](d, 9, sidebar=True)
            package['click_scene_widget'](d, 'wireframe', ['wireframe'])
            package['scroll_details'](d, -9, sidebar=True)
            def wire_preview():
                row = themed(theme.lower())
                if row and ('--wireframe' in row[2]) == wireframe:
                    return row
            row = active_preview(theme + ' wireframe preview', wire_preview)
            require(('--wireframe' in row[2]) == wireframe, 'wrong preview wireframe')
            push(d, 'apply-theme-' + theme.lower(), 'Apply wallpaper')
            until('saved live theme and wireframe', lambda: tomllib.loads(saved.read_text())['revision'] == start_revision + offset)
            engine = tomllib.loads(saved.read_text())['last_confirmed']['engine']
            require(find_pipes()[0] == first and engine['theme'] == theme.lower()
                    and engine.get('wireframe', False) == wireframe,
                    'STYLE restarted or saved the wrong theme/wireframe')
            animation(d, 'wallpaper-after-' + theme.lower())

        published_edits = [(5, False), (6, True)] if d.args.published_pipes_style else []
        for offset, reset in published_edits:
            label = 'published-style-reset' if reset else 'published-style-edit'
            edit_published_style(d, label, reset=reset)
            expected_style = dict(PUBLISHED_STYLE)
            if d.args.r7:
                expected_style.update({'--joints': 'gear', '--pulse': '1.2'})

            def style_preview():
                row = themed('sunset')
                if not row:
                    return None
                args = row[2]
                pairs = set(zip(args, args[1:]))
                if reset:
                    return row if ('--joints', 'teapot') in pairs and not {
                        '--camera-speed', '--pipe-radius', '--glow', '--pulse',
                    }.intersection(args) else None
                if expected_style.items() <= pairs and PUBLISHED_FLAGS <= set(args):
                    return row

            row = active_preview(label + '-preview', style_preview)
            require(not {'--beat-clock', '--audio', '--audio-source', '--status-fd'}.intersection(row[2]),
                    'advanced preview opened a live receiver or capture')
            receipt(d, label + '-preview-argv', pid=row[0], argv=row[2])
            if not reset:
                preview_animation(d, label + '-preview-frames')
            package['scroll_details'](d, -10, sidebar=True)
            push(d, label + '-apply', 'Apply wallpaper')
            until('saved published style', lambda: tomllib.loads(saved.read_text())['revision'] == start_revision + offset)
            engine = tomllib.loads(saved.read_text())['last_confirmed']['engine']
            require(find_pipes()[0] == first, 'published STYLE restarted the renderer')
            fields = {'radius', 'camera_speed', 'glow', 'pulse'}
            expected = {'radius': 1.25, 'camera_speed': 1.5, 'glow': True}
            if d.args.r7:
                expected['pulse'] = 1.2
            if reset:
                require(engine['joints'] == 'teapot' and not fields.intersection(engine), str(engine))
            else:
                require(engine['joints'] == expected_style['--joints'] and
                        all(engine[k] == v for k, v in expected.items()), str(engine))
            animation(d, label + '-wallpaper-frames')
            receipt(d, label + '-kept-wallpaper', pid=first, engine=engine)

        def reaped(label, child):
            until(f'reaped preview after {label}', lambda: not Path('/proc', str(child)).exists())
            assert_active_preview(d, label, owner.pid, d.args.pipes, None, seen)
            require(F['live'](first), f'{label} stopped the wallpaper')
            stopped.append(child)
            receipt(d, f'preview reaped after {label}', preview=child, wallpaper=first)

        active = active_preview('Pipes preview before Hide')[0]
        S['press_hide'](d)
        until('Settings hidden', lambda: not F['toplevels'](d))
        reaped('Hide', active)
        with d.process('reopen-pipes', cli, extra=extra, service=False) as reopen:
            require(reopen.wait(timeout=5) == 0, 'Settings reopen failed')
        F['window'](d, owner.pid)
        active = active_preview('Pipes preview before Pause')[0]
        before = saved.read_bytes()
        push(d, 'pause-pipes', 'Pause wallpaper')
        until('Pause reaped preview and wallpaper', lambda: all(not Path('/proc', str(p)).exists()
                                                                 for p in (active, first)))
        stopped.append(active)
        assert_active_preview(d, 'Pause', owner.pid, d.args.pipes, None, seen)
        require(saved.read_bytes() == before, 'Pause wrote profile')
        receipt(d, 'preview and wallpaper reaped after Pause', preview=active, wallpaper=first)
        push(d, 'resume-pipes', 'Resume wallpaper')
        first = until('Pipes wallpaper after Resume', find_pipes)[0]
        stopped.append(first)
        active = active_preview('Pipes preview after Resume')[0]
        push(d, 'app-settings-from-pipes', 'App Settings')
        reaped('switching to App Settings', active)
        push(d, 'quiet-pipes', 'Turn on Quiet mode')
        until('Quiet reaped Pipes wallpaper', lambda: not Path('/proc', str(first)).exists())
        push(d, 'return-to-pipes-in-quiet', 'Wallpaper')
        S['status'](d, 'quiet-no-pipes-preview', 'Quiet mode is on')
        assert_active_preview(d, 'Quiet', owner.pid, d.args.pipes, None, seen)
        require(saved.read_bytes() == before, 'Quiet wrote profile')
        push(d, 'resume-pipes-from-quiet', 'Turn off Quiet mode & Resume')
        first = until('Pipes wallpaper after Quiet', find_pipes)[0]
        stopped.append(first)
        # Quiet intentionally requires a fresh preview choice after exit.
        push(d, 'restart-pipes-preview', 'Preview 3D Pipes')
        active = active_preview('Pipes preview after reopening')[0]
        push(d, 'switch-local', 'Local')
        reaped('switching to Local', active)
        push(d, 'select-magenta', 'Magenta')
        push(d, 'apply-glsl', 'Apply wallpaper')
        F['pixels'](d, 'glsl-wallpaper', F['PEER'], F['COLORS']['Magenta'])
        S['status'](d, 'glsl-saved', 'Confirmed Magenta')
        require(not Path('/proc', str(first)).exists() and not find_pipes(), 'Pipes child survived GLSL apply')
        def paper_child():
            for pid in package['direct'](owner.pid):
                proc = Path('/proc', str(pid))
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    if (proc / 'exe').resolve(strict=True) in {d.args.renderer, d.args.renderer.with_name('.papertoy-wrapped')}:
                        return pid
        paper = until('owned GLSL wallpaper', paper_child)
        push(d, 'switch-pipes', '3D Pipes')
        second = apply_pipes('pipes-from-glsl')
        active_preview('Pipes preview before Quit')
        require(not Path('/proc', str(paper)).exists() and first != second, 'GLSL child survived Pipes apply')
        raw = saved.read_bytes()
        push(d, 'quit-playing-pipes', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=6) == 0 and not Path('/proc', str(second)).exists(), 'Quit did not reap Pipes')
        assert_active_preview(d, 'Quit while playing Pipes', owner.pid, d.args.pipes, None, seen)
        F['pixels'](d, 'bare-after-quit', F['PEER'], bare)

    path_dir = d.root / 'optional-bin'
    path_dir.mkdir()
    (path_dir / 'paperpipes').symlink_to(d.args.pipes)
    without_pipes = {**extra, 'RUNEPAPER_PIPES_ENGINE': '', 'PATH': f"{path_dir}:{d.env['PATH']}"}
    with d.process('missing-pipes', cli, extra=without_pipes, service=False) as missing:
        F['window'](d, missing.pid)
        S['status'](d, 'saved-pipes-unavailable', 'external paperpipes executable')
        lines = F['read_ui'](d, 'source-switcher-without-pipes', enlarge=True)
        labels = [' '.join(word['text'].lower() for word in line) for line in lines]
        require(all('3d pipes' != line.strip() for line in labels), 'missing engine still offered as a source')
        require(saved.read_bytes() == raw, 'opening Settings without Pipes rewrote profile')
        push(d, 'quit-missing-pipes', 'Quit Papertoy Desktop')
        require(missing.wait(timeout=6) == 0, 'missing binary made Quit fail')
    return ([owner.pid, paper, second, missing.pid, *stopped, *seen]
            + legacy_preview(d, cli, extra, bare)
            + quit_stalled_preview(d, cli, extra, 'png')
            + quit_stalled_preview(d, cli, extra, 'live')
            + microphone_resume(d, stack, cli, extra, saved))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'pipes', 'renderer', 'egl-vendor', 'vulkan-icd'):
        p.add_argument('--' + key, type=lambda value: Path(value).resolve(strict=True),
                       required=key in ('package', 'pipes', 'renderer'))
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--older-pipes', type=lambda value: Path(value).resolve(strict=True))
    p.add_argument('--published-pipes-style', action='store_true', help='exercise PaperPipes bb0a65c style controls')
    p.add_argument('--r7', action='store_true', help='exercise PaperPipes 1b7ed4c themes, gear and pulse')
    args = p.parse_args()
    args.published_pipes_style |= args.r7
    args.with_tray = False
    logs = args.evidence.resolve()
    logs.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-pipes-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        d = F['Desktop'](Path(root), logs, args)
        stopped = test(d, stack) + [p.pid for p in d.children.values()]
    F['SHARED']['checkpoint']()
    require(not any(map(F['live'], stopped)) and not Path(root).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: external Pipes package', stopped=stopped, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
