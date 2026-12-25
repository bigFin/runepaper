#!/usr/bin/env python3
"""Install a built desktop output in a fresh Nix profile; start by desktop ID on private Sway.

Use the exact renderer path in the installed desktop wrapper. The private test needs
headless Sway, grim, tesseract, wtype, gtk-launch, D-Bus, PipeWire and WirePlumber. Optionally pass
--egl-vendor and --vulkan-icd for software rendering, and --with-tray for Swaybar.
"""
import argparse
import contextlib
import ctypes
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import shutil
import signal
import subprocess as sp
import tempfile
import time
import tomllib

S = runpy.run_path(str(Path(__file__).with_name('desktop-session.py')))
A = runpy.run_path(str(Path(__file__).with_name('audio-privacy.py')))
F = S['F']
until, require, receipt, live = (F[k] for k in ('until', 'require', 'receipt', 'live'))
APP = 'io.github.bigFin.PapertoyDesktop'


def direct(pid):
    return {int(n) for t in Path(f'/proc/{pid}/task').glob('*/children')
            for n in t.read_text().split()}


def descendants(pid):
    children = direct(pid)
    return children.union(*(descendants(c) for c in children))


def reap():
    # gtk-launch detaches its client. As Linux subreaper, own orphans from THIS
    # fixture only, including a failed startup before a compositor reports a PID.
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for pid in descendants(os.getpid()):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, sig)
        for _ in range(20):
            try:
                while os.waitpid(-1, os.WNOHANG)[0]:
                    pass
            except ChildProcessError:
                return
            time.sleep(.05)
    require(not descendants(os.getpid()), 'orphaned fixture descendants')


def scroll_details(d, steps, *, sidebar=False):
    rect = F['window'](d)['rect']
    x = rect['x'] + (min(150, rect['width'] // 3) if sidebar else rect['width'] * 2 // 3)
    y = rect['y'] + rect['height'] // 2
    ms = lambda: int(time.monotonic() * 1000) & 0xffffffff
    F['wire'](d, 5, 1, ms(), x, y, 1920, 800)  # private virtual pointer
    F['wire'](d, 5, 4)
    time.sleep(.1)  # Let the compositor deliver the pointer enter before the wheel.
    F['wire'](d, 5, 5, 0)  # wl_pointer.axis_source.wheel
    # wire() packs raw unsigned words, including the signed axis values.
    F['wire'](d, 5, 7, ms(), 0, (steps * 15 * 256) & 0xffffffff, steps & 0xffffffff)
    F['wire'](d, 5, 4)
    receipt(d, 'scroll wallpaper details', steps=steps, pointer=[x, y])


def click_scene_widget(d, label, words):
    # Unlike ordinary buttons, the Scenes disclosure also has a count and a
    # glyph. Find the words on their own line segment rather than matching an
    # exact OCR rendering of the glyphs.
    def locate():
        for enlarge in (False, True):
            for line in F['read_ui'](d, label, enlarge=enlarge):
                line = [(word, re.sub(r'^\W+|\W+$', '', word['text']).lower()) for word in line]
                line = [(word, text) for word, text in line if text]
                text = [text for _, text in line]
                for i in range(len(text) - len(words) + 1):
                    if text[i:i + len(words)] == words:
                        a, b = line[i][0], line[i + len(words) - 1][0]
                        return ((int(a['left']) + int(b['left']) + int(b['width'])) // 2,
                                int(a['top']) + int(a['height']) // 2)
    x, y = until('Scenes control ' + ' '.join(words), locate)
    F['click'](d, x, y)
    receipt(d, label, control=words, click=[x, y])


def ctrl_key(d, key):
    # Let the client receive the virtual keyboard's keymap and modifier event
    # before wtype sends the key or destroys the virtual device.
    d.run('wtype', '-M', 'ctrl', '-s', '150', '-k', key, '-s', '150', '-m', 'ctrl')


def test(d, stack, profile):
    a = d.args
    entry = Path('share/applications') / (APP + '.desktop')
    cli = Path('bin/papertoy-desktop')
    validator = Path('libexec/validate-glsl')
    recovery = Path('bin/papertoy-recover-wallpaper')
    icon = Path('share/icons/hicolor/scalable/apps') / (APP + '.svg')
    symbolic_name = APP + '-symbolic'
    symbolic = icon.with_name(symbolic_name + '.svg')
    root = Path(__file__).resolve().parents[1]
    notices = Path('share/licenses/papertoy-desktop')
    expected_notices = {notices / p.name: p for p in (root / 'desktop/companion/notices').iterdir()}
    expected_notices[notices / 'PaperToy-GPL-3.0.txt'] = root / 'LICENSE'
    controls = () if a.legacy_auto_restore else (Path('bin/runepaper-ctl'),)
    installed = (entry, cli, Path('bin/papertoy-screensaver'), recovery, validator, icon, symbolic, *controls, *expected_notices)
    nix = shutil.which('nix')
    def profile_cmd(*words):
        cmd = [nix, 'profile', words[0], '--offline', '--profile', str(profile), *map(str, words[1:])]
        return sp.run(cmd, check=True, text=True, capture_output=True, timeout=45).stdout
    profile_cmd('add', a.package)
    require(all((profile / path).resolve() == (a.package / path) for path in installed),
            'profile did not install the candidate files')
    require(all((profile / path).read_bytes() == source.read_bytes()
                for path, source in expected_notices.items()), 'packaged notices differ from their sources')
    require(os.access(profile / validator, os.X_OK), 'packaged shader validator is not executable')
    require(all(os.access(profile / path, os.X_OK) for path in controls), 'packaged runepaper-ctl is not executable')
    require(f'Icon={APP}' in (profile / entry).read_text().splitlines()
            and (profile / icon).read_bytes() == (root / 'desktop/companion/src/art/papertoy.svg').read_bytes(),
            'app menu entry does not reference the branded icon')
    require((profile / symbolic).read_bytes() == (root / 'desktop/companion/src/art/papertoy-symbolic.svg').read_bytes(),
            'symbolic tray icon does not match the symbolic artwork source')
    files = sorted(p.relative_to(a.package) for p in a.package.rglob('*') if not p.is_dir())
    require(files == sorted(installed), f'unexpected package files, autostart or services: {files}')
    def manifest():
        return json.loads(profile_cmd('list', '--json'))
    receipt(d, 'temp profile installed', manifest=manifest(), files=list(map(str, files)),
            package=str(a.package), renderer=str(a.renderer), entry=(profile / entry).read_text())
    d.env['XDG_DATA_DIRS'] = str(profile / 'share')
    F['start'](d, stack)
    source_config = d.config / 'pipewire/pipewire.conf.d'
    source_config.mkdir(parents=True)
    (source_config / '10-test-source.conf').write_text(
        'context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }\n')
    # Use a clocked virtual microphone. The synthetic tone source can run
    # out of buffers during a long UI journey and make the renderer's audio
    # supervisor reconnect even without a wallpaper request.
    receipt(d, 'private audio graph', devices=A['private_audio'](d, stack, virtual_sources=True))
    bus = ['busctl', '--address='+d.env['DBUS_SESSION_BUS_ADDRESS'], '--json=short', '--auto-start=no']
    watcher = 'org.kde.StatusNotifierWatcher'
    def items():
        out = d.run(*bus, 'get-property', watcher, '/StatusNotifierWatcher', watcher,
                    'RegisteredStatusNotifierItems', check=False)
        return json.loads(out)['data'] if out.strip() else None
    def tray_action(label, *, enabled=True):
        item, = until('one tray item', lambda: rows if len(rows := items() or []) == 1 else None)
        svc, _, obj = item.partition('/')
        path = json.loads(d.run(*bus, 'get-property', svc, '/' + (obj or 'StatusNotifierItem'),
                                'org.kde.StatusNotifierItem', 'Menu'))['data']
        command = (*bus, 'call', svc, path, 'com.canonical.dbusmenu')
        layout = json.loads(d.run(*command, 'GetLayout', 'iias', '0', '1', '0'))['data'][1]
        for item in layout[2]:
            item_id, props, _ = item['data']
            if (props.get('label', {}).get('data') == label
                    and props.get('enabled', {}).get('data', True) == enabled):
                return (*command, 'Event', 'isvu', str(item_id), 'clicked', 'i', '0', '0')
    for name in (watcher, 'org.freedesktop.StatusNotifierWatcher'):
        require(json.loads(d.run(*bus, 'call', 'org.freedesktop.DBus', '/org/freedesktop/DBus',
                'org.freedesktop.DBus', 'NameHasOwner', 's', name))['data'] == [False], 'unexpected watcher')
    if a.with_tray:
        if a.quickshell:
            qml = d.root / 'tray.qml'
            qml.write_text('''import QtQuick
import Quickshell
import Quickshell.Services.SystemTray
PanelWindow {
    screen: Quickshell.screens.find(screen => screen.name === "HEADLESS-1")
    anchors { top: true; left: true }
    implicitWidth: 64
    implicitHeight: 40
    exclusiveZone: 0
    color: "#314159"
    Image {
        anchors.centerIn: parent
        width: 24
        height: 24
        source: SystemTray.items.values[0]?.icon ?? ""
    }
}
''')
            stack.enter_context(d.process('quickshell', a.quickshell, '-p', qml, extra={
                'QT_QPA_PLATFORM': 'wayland', 'QT_QUICK_BACKEND': 'software',
                'XDG_DATA_DIRS': str(d.root / 'empty-themes'),
            }))
        else:
            stack.enter_context(d.process('swaybar', 'swaybar', '-b', 'smoke', '-s', d.env['SWAYSOCK']))
        until('empty private tray', lambda: items() == [])
    lib = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    lib.mkdir(parents=True)
    cyan = (S['SPIKE'] / 'shaders/Cyan field.glsl').read_bytes()
    magenta = (S['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes()
    (lib / 'Cyan.glsl').write_bytes(cyan)
    shader = lib / 'Magenta.glsl'
    shader.write_bytes(magenta)
    saved = d.config / 'papertoy/launcher.toml'
    require(not saved.exists(), 'fixture is not fresh')
    empty = d.root / 'empty-bin'
    empty.mkdir()
    extra = {'PATH': str(empty), **F['renderer_env'](d)}
    if a.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(a.vulkan_icd)
    def launch(label, retained_flags=()):
        launched = stack.enter_context(d.process(label, shutil.which('gtk-launch'), APP, extra=extra, service=False))
        require(launched.wait(timeout=8) == 0, 'gtk-launch failed')
        # Keep the dispatch process context open through Quit: its cleanup
        # kills its group, which can also contain the detached Settings app.
        try:
            n = F['window'](d)
        except F['Failure']:
            (d.logs / (label + '-tree.json')).write_bytes(d.run('swaymsg', '-r', '-t', 'get_tree'))
            raise
        pid = n['pid']
        require(n['app_id'] == APP and pid in descendants(os.getpid()), 'wrong window/controller')
        args = (Path(f'/proc/{pid}/cmdline').read_bytes().rstrip(b'\0').split(b'\0'))
        env = Path(f'/proc/{pid}/environ').read_bytes().split(b'\0')
        browser, = [os.fsdecode(v.removeprefix(b'PAPERTOY_FILE_BROWSER='))
                    for v in env if v.startswith(b'PAPERTOY_FILE_BROWSER=')]
        require(browser.startswith('/nix/store/') and Path(browser).name == 'gio' and
                os.access(browser, os.X_OK) and
                b'PAPERTOY_PREVIEW_HELPER=' + os.fsencode(a.package / validator) in env,
                'installed file browser or preview helper is missing')
        require(args[1:] == [b'--validator', os.fsencode(a.package / validator),
                             b'--renderer', os.fsencode(a.renderer), *retained_flags] and
                b'PATH='+os.fsencode(empty) in env,
                f'not the installed controller/empty PATH: {args}')
        F['sway'](d, f'[con_id={n["id"]}]', 'resize', 'set', '900', '650')
        F['sway'](d, f'[con_id={n["id"]}]', 'move', 'position', 'center')
        receipt(d, label, controller=pid, executable=os.readlink(f'/proc/{pid}/exe'),
                argv=list(map(os.fsdecode, args)), path=str(empty), app_id=APP, file_browser=browser)
        return pid
    exe = a.renderer.with_name('.papertoy-wrapped')
    def wallpaper_children(owner):
        return [p for p in direct(owner) if Path(f'/proc/{p}/exe').resolve() == exe]
    def recording_streams():
        return [n for n in json.loads(d.run('pw-dump'))
                if n.get('info', {}).get('props', {}).get('media.class') == 'Stream/Input/Audio']
    def recorder_pid(child):
        graph = {n['id']: n for n in json.loads(d.run('pw-dump'))}
        stream, = [n['info']['props'] for n in graph.values()
                   if n.get('info', {}).get('props', {}).get('media.class') == 'Stream/Input/Audio']
        pid = int(graph[int(stream['client.id'])]['info']['props']['pipewire.sec.pid'])
        require(pid in direct(child), 'record node was not opened by the packaged renderer')
        return pid
    def renderer(owner, mode, output=F['PEER']):
        def sample():
            matches = wallpaper_children(owner)
            require(len(matches) <= 1, 'duplicate renderers')
            if matches:
                p, = matches
                args = list(map(os.fsdecode, Path(f'/proc/{p}/cmdline').read_bytes().rstrip(b'\0').split(b'\0')))
                want = [mode, '--output', output] if output else ['--all-displays', mode]
                if mode == '--audio-reactive':
                    want += ['--audio-recipe', 'pulse-zoom', '--audio-recipe-strength', '0.7']
                require(args[1:-1] == want, f'wrong renderer args: {args}')
                recorder = recorder_pid(p) if mode == '--audio-reactive' else None
                receipt(d, 'owned renderer', controller=owner, pid=p, executable=str(exe), argv=args,
                        recorder=recorder, recorder_exe=os.readlink(f'/proc/{recorder}/exe') if recorder else None)
                return p
        return until('packaged renderer', sample)
    def quit(owner, child=None):
        F['push'](d, 'quit-'+str(owner), 'Quit Papertoy Desktop')
        until('controller and child stopped', lambda: not live(owner) and
              (child is None or not live(child)) and not F['toplevels'](d))
        if child is not None:
            # Wait for PipeWire to clear any teardown-in-flight recorder stream from the
            # just-stopped renderer before the next silent session watch begins.
            until('no lingering audio stream after quit', lambda: not recording_streams())
    def check_idle(owner, label):
        S['status'](d, label, 'Use Apply wallpaper to start the saved wallpaper')
        require(not wallpaper_children(owner), f'{label} unexpectedly started playback')
        require(saved.read_bytes() == raw, f'{label} rewrote the saved wallpaper')
    def confirm(rev, playback):
        def sample():
            if saved.is_file():
                raw = saved.read_bytes()
                data = tomllib.loads(raw.decode())
                if data['revision'] == rev:
                    content = dict(shader_path=str(shader), shader_source=shader.read_text())
                    want = dict(selected_output=F['PEER'])
                    if playback:
                        want['engine'] = dict(kind='paper-toy', brightness=100,
                            content=dict(kind='glsl', **content),
                            audio=dict(mode='system-playback', recipe='pulse-zoom', controls=dict(
                                time_reactive=False, time_strength_percent=135,
                                visual_reactive=False, visual_strength_percent=100, recipe_strength_percent=70)))
                    else:
                        want.update(content)
                    require(data == dict(version=2 if playback else 1, revision=rev, last_confirmed=want),
                            f'wrong profile: {data}')
                    (d.logs / f'profile-{rev}.toml').write_bytes(raw)
                    return raw
        return until(f'confirmed revision {rev}', sample)
    pids = []
    with A['watch'](d, 'fresh-off', silent=True):
        owner = launch('fresh')
        pids.append(owner)
        S['status'](d, 'idle', 'Choose a shader')
        require(not wallpaper_children(owner) and not saved.exists(),
                'fresh Library started or saved a wallpaper')
        if a.with_tray:
            (item,) = until('one registered item', lambda: rows if len(rows := items() or []) == 1 else None)
            svc, _, obj = item.partition('/')
            sni = (*bus, 'get-property', svc, '/' + (obj or 'StatusNotifierItem'), 'org.kde.StatusNotifierItem')
            name = json.loads(d.run(*sni, 'IconName'))['data']
            (width, height, argb), = json.loads(d.run(*sni, 'IconPixmap'))['data']
            require(name == '' and (width, height) == (24, 24)
                    and len(argb) == 24 * 24 * 4,
                    'tray must publish pixels without asking the panel to look up an icon name')
            pixels = {tuple(argb[i:i + 4]) for i in range(0, len(argb), 4)}
            require(argb[0] == 0 and any(a >= 220 for a, _, _, _ in pixels)
                    and all(a == 0 or r == g == b == 255 for a, r, g, b in pixels),
                    'tray pixmap is missing the white dots or transparent background')
            if a.quickshell:
                def tray_drawn():
                    stride, _, rgb, _ = F['frame'](d, F['TARGET'])
                    panel = b''.join(rgb[3 * stride * y:3 * (stride * y + 64)] for y in range(40))
                    dots = sum(min(p) > 120 and max(p) - min(p) < 30
                               for p in (panel[i:i + 3] for i in range(0, len(panel), 3)))
                    return (panel.count(b'\x31\x41\x59') > 1500 and dots > 5
                            and b'\xd9\x00\xd8' not in panel)
                try:
                    until('Quickshell draws the PaperToy logo without the app icon theme', tray_drawn)
                finally:
                    (d.logs / 'quickshell-tray.png').write_bytes(d.run('grim', '-o', F['TARGET'], '-t', 'png', '-'))
            (d.logs / 'branded-tray.png').write_bytes(d.run('grim', '-o', F['TARGET'], '-t', 'png', '-'))
            receipt(d, 'branded tray icon', width=width, height=height, icon_name=name)
        F['push'](d, 'choose-magenta', 'Magenta')
        # These controls must be clickable in the initial 900×650 workspace
        # without opening a tab or scrolling either column.
        F['push'](d, 'all-displays', 'All Displays')
        F['push'](d, 'target', F['PEER'])
        F['push'](d, 'apply-off', 'Apply wallpaper')
        F['pixels'](d, 'off-frame', F['PEER'], F['COLORS']['Magenta'])
        confirm(1, False)
        first = renderer(owner, '--no-audio')
        pids.append(first)
        if a.with_tray:
            until('Next disabled without two favorites', lambda: tray_action('Next in Playlist', enabled=False))
            seen_frames = set()
            def tray_spinning():
                (w, h, frame), = json.loads(d.run(*sni, 'IconPixmap'))['data']
                require((w, h) == (24, 24) and len(frame) == 24 * 24 * 4,
                        'spinning tray frame changed dimensions')
                pxs = {tuple(frame[i:i + 4]) for i in range(0, len(frame), 4)}
                require(frame[0] == 0 and any(al >= 220 for al, _, _, _ in pxs)
                        and all(al == 0 or r == g == b == 255 for al, r, g, b in pxs),
                        'spinning tray frame broke white-on-transparency invariant')
                if frame != argb:
                    seen_frames.add(bytes(frame))
                return len(seen_frames) >= 2
            until('tray spins while wallpaper is running', tray_spinning)
            # Prove the same monitor sees live traffic before measuring silence.
            log = d.logs / 'tray-signals.log'
            match = "type='signal',interface='org.kde.StatusNotifierItem',member='NewIcon'"
            with log.open('wb') as output, sp.Popen(
                ['dbus-monitor', '--session', match], env=d.env, stdout=output,
            ) as mon:
                def icon_signals():
                    require(mon.poll() is None, 'dbus-monitor exited during the tray test')
                    return log.read_bytes().count(b'member=NewIcon')
                try:
                    until('dbus-monitor sees a spinning NewIcon', icon_signals)
                    F['push'](d, 'pause-for-tray', 'Pause wallpaper')
                    until('tray restores static frame when paused',
                          lambda: json.loads(d.run(*sni, 'IconPixmap'))['data'][0][2] == argb)
                    time.sleep(0.125)  # Allow the final static icon signal to arrive.
                    baseline = icon_signals()
                    time.sleep(0.45)
                    paused_signals = icon_signals() - baseline
                finally:
                    mon.kill()
            require(paused_signals == 0, f'tray emitted {paused_signals} NewIcon signals while paused')
            require(json.loads(d.run(*sni, 'IconPixmap'))['data'][0][2] == argb,
                    'tray kept animating while wallpaper was paused')
            F['push'](d, 'resume-for-tray', 'Resume wallpaper')
            resumed = set()
            def tray_resumed_spinning():
                (w, h, frame), = json.loads(d.run(*sni, 'IconPixmap'))['data']
                require((w, h) == (24, 24) and len(frame) == 24 * 24 * 4,
                        'resumed spinning tray frame changed dimensions')
                if frame != argb:
                    resumed.add(bytes(frame))
                return len(resumed) >= 2
            until('tray resumes spinning across multiple distinct frames', tray_resumed_spinning)
            first = renderer(owner, '--no-audio')
            pids.append(first)
            receipt(d, 'spinning tray icon', distinct_frames=len(seen_frames),
                    paused_new_icon_signals=paused_signals, resumed_frames=len(resumed))
        F['push'](d, 'select-playback', 'System playback')
    monitor = A['A'] + ':monitor'
    with A['watch'](d, 'playback', [monitor]):
        F['push'](d, 'apply-playback', 'Apply wallpaper')
        A['linked'](d, monitor)
        raw = confirm(2, True)
        child = renderer(owner, '--audio-reactive')
        pids.append(child)
        require(not live(first), 'previous Off child survived')
        F['pixels'](d, 'playback-frame', F['PEER'], F['COLORS']['Magenta'])
        S['press_hide'](d)
        until('Settings hidden with wallpaper still running', lambda: not F['toplevels'](d))
        require(wallpaper_children(owner) == [child], 'hiding Settings replaced the renderer')
        require(launch('reopen-running') == owner and wallpaper_children(owner) == [child],
                'opening Settings on a running controller replaced the controller or renderer')
        quit(owner, child)
    if a.legacy_auto_restore:
        with A['watch'](d, 'old-restore', [monitor]):
            owner = launch('restored')
            A['linked'](d, monitor)
            child = renderer(owner, '--audio-reactive')
            pids.extend([owner, child])
            F['pixels'](d, 'restore-frame', F['PEER'], F['COLORS']['Magenta'])
            require(saved.read_bytes() == raw, 'restore rewrote the profile')
    else:
        with A['watch'](d, 'cold-settings', silent=True), contextlib.ExitStack() as watch:
            no_writes = S['no_writes'](saved.parent, watch)
            owner = launch('cold-settings')
            check_idle(owner, 'cold-settings-idle')
            no_writes()
            pids.append(owner)
        quit(owner)
        login = d.config / 'autostart' / (APP + '.desktop')
        login.parent.mkdir()
        legacy = ('[Desktop Entry]\nType=Application\nName=Restore Papertoy wallpaper\n'
                  'Terminal=false\nStartupNotify=false\nX-Papertoy-Managed=true\n'
                  f'Exec="{profile / cli}" --background\n')
        login.write_text(legacy)
        marker = d.config / 'papertoy-desktop/start-in-tray-managed'
        for label, args in [
            ('legacy-xdg', shlex.split(legacy.split('Exec=', 1)[1])),
            ('managed-tray', [profile / cli, '--tray-only']),
        ]:
            if label == 'managed-tray':
                marker.parent.mkdir()
                marker.touch()
            with A['watch'](d, label, silent=True), contextlib.ExitStack() as watch:
                no_writes = S['no_writes'](saved.parent, watch)
                proc = stack.enter_context(d.process(label, *args, extra=extra, service=False))
                session_dirs = lambda: [p for p in d.runtime.rglob('*')
                                        if p.is_socket() and 'papertoy' in str(p)]
                until('controller activation socket', session_dirs)
                require(proc.poll() is None and not F['toplevels'](d) and
                        not wallpaper_children(proc.pid), f'{label} did not start idle and windowless')
                owner = launch(label + '-settings', [os.fsencode(args[-1])])
                require(owner == proc.pid, 'Settings did not reopen the one existing controller')
                check_idle(owner, label + '-idle')
                no_writes()
                require(login.read_text() == legacy, 'startup rewrote the legacy autostart entry')
                pids.append(owner)
            if label == 'legacy-xdg':
                quit(owner)
        login.unlink()
        login.parent.rmdir()
        marker.unlink()
        marker.parent.rmdir()
    mic = A['MIC'] + ':capture'
    endpoints = [monitor] if a.legacy_auto_restore else [monitor, mic]
    with A['watch'](d, 'display-only-apply-and-live-audio-swap', endpoints):
        # No Library choice during this launch: a display-only Apply must not
        # use Cyan (the first file) or re-read the now-edited Magenta on disk.
        shader.write_bytes(cyan)
        F['push'](d, 'all-after-restore', 'All Displays')
        F['push'](d, 'apply-display-only', 'Apply wallpaper')
        A['linked'](d, monitor)
        S['status'](d, 'confirmed-saved-shader', 'Confirmed Magenta on All Displays')
        F['pixels'](d, 'display-only-frame', F['PEER'], F['COLORS']['Magenta'])
        before = tomllib.loads(raw.decode())
        raw = saved.read_bytes()
        after = tomllib.loads(raw.decode())
        before['revision'] += 1
        before['last_confirmed']['selected_output'] = {'policy': 'all'}
        require(after == before and shader.read_bytes() == cyan,
                'settings-only Apply did not preserve the saved shader snapshot')
        # The unified workspace can keep an independent preview helper alive.
        child = renderer(owner, '--audio-reactive', output=None)
        pids.append(child)
        if not a.legacy_auto_restore:
            shader.write_bytes(magenta)

            def expect_color(label, color):
                F['pixels'](d, label + '-frame', F['PEER'], F['COLORS'][color])
                S['status'](d, label + '-saved', 'Confirmed ' + color)

            def apply_color(label, color):
                F['push'](d, label, 'Apply wallpaper')
                expect_color(label, color)

            def confirm_microphone():
                # The highlighted button's middle word can be misread. Use
                # both ends of its label on the same row as Cancel, and
                # click the middle of that button, not the Cancel button.
                label = 'confirm-mic-while-paused'

                def locate():
                    for line in F['read_ui'](d, label, enlarge=True):
                        words = [word['text'].strip().casefold() for word in line]
                        if words[:2] != ['cancel', 'confirm'] or words[-1:] != ['apply']:
                            continue
                        cancel, first, last = line[0], line[1], line[-1]
                        return ((int(first['left']) + int(last['left']) + int(last['width'])) // 2,
                                int(cancel['top']) + int(cancel['height']) // 2)

                click = until('rendered microphone confirmation button', locate)
                F['click'](d, *click)
                receipt(d, label, control='Confirm microphone & Apply', click=click)
                expect_color(label, 'Magenta')

            def streams():
                return [n['info']['props']['object.serial'] for n in recording_streams()]

            def choose(label, color):
                F['push'](d, label, color)
                rect = F['window'](d)['rect']
                # Sample inside the Settings preview, not the wallpaper on
                # this output or the separate output checked by apply_color.
                x0 = rect['x'] + int(rect['width'] * .37)
                x1 = rect['x'] + int(rect['width'] * .92)
                y0, y1 = rect['y'] + 125, rect['y'] + 285
                expected = F['COLORS'][color]

                def preview():
                    width, _, pixels, ppm = F['frame'](d, F['TARGET'])
                    count = 0
                    for y in range(y0, y1):
                        row = pixels[3 * (y * width + x0):3 * (y * width + x1)]
                        count += sum(pixel == expected for pixel in zip(row[::3], row[1::3], row[2::3]))
                    if count >= 5000:
                        (d.logs / (label + '-preview.ppm')).write_bytes(ppm)
                        return count

                receipt(d, label + ': visible preview', color=color,
                        matching_pixels=until(color + ' in the Settings preview', preview))

            playback_streams = streams()
            require(len(playback_streams) == 1, 'expected one system playback stream')
            choose('select-system-swap', 'Cyan')
            apply_color('swap-system-playback', 'Cyan')
            require(wallpaper_children(owner) == [child] and streams() == playback_streams,
                    'system playback swap replaced its renderer or capture stream')
            receipt(d, 'system playback shader swapped in place', pid=child, streams=playback_streams)

            F['push'](d, 'pause-before-mic', 'Pause wallpaper')
            until('paused with no renderer or audio', lambda: not live(child) and not streams())
            choose('select-after-system-pause', 'Magenta')
            # At this window size the display controls can push the audio
            # buttons below the details viewport. Scroll to the actual button.
            scroll_details(d, 2)
            F['push'](d, 'select-synthetic-mic', 'Microphone')
            F['push'](d, 'request-mic-while-paused', 'Apply wallpaper')
            S['status'](d, 'paused-mic-prompt', 'Allow microphone capture')
            require(not wallpaper_children(owner) and not streams(),
                    'paused Apply opened a microphone before confirmation')
            confirm_microphone()
            A['linked'](d, mic)
            mic_child, = wallpaper_children(owner)
            pids.append(mic_child)
            mic_streams = streams()
            require(len(mic_streams) == 1, 'expected one synthetic microphone stream')
            scroll_details(d, -4)
            choose('select-mic-swap', 'Cyan')
            apply_color('swap-live-mic', 'Cyan')
            after_children, after_streams = wallpaper_children(owner), streams()
            require(after_children == [mic_child] and after_streams == mic_streams,
                    f'microphone swap changed renderer {[mic_child]} to {after_children} '
                    f'or capture streams {mic_streams} to {after_streams}')
            receipt(d, 'microphone shader swapped in place', pid=mic_child, streams=mic_streams)

            def check_live(label, gain, name, color):
                F['push'](d, label, 'Apply wallpaper')
                F['pixels'](d, label + '-frame', F['PEER'], color)
                S['status'](d, label + '-confirmed', 'Confirmed ' + name)
                engine = tomllib.loads(saved.read_text())['last_confirmed']['engine']
                require(engine['brightness'] == gain and engine['audio']['recipe'] == 'shader-only'
                        and engine['audio']['mode'] == 'microphone'
                        and Path(engine['content']['shader_path']).stem == name, f'wrong live settings: {engine}')
                require(wallpaper_children(owner) == [mic_child] and streams() == mic_streams
                        and recorder_pid(mic_child) == recorder, 'live controls replaced PaperToy or the recorder')
                receipt(d, label + ' confirmed without a new prompt', pid=mic_child,
                        recorder=recorder, streams=mic_streams, brightness=gain, recipe='shader-only', shader=name)

            recorder = recorder_pid(mic_child)
            receipt(d, 'before live controls', pid=mic_child, recorder=recorder, streams=mic_streams)
            # Expose the recipe row and numeric editor without changing display policy.
            window = f'[con_id={F["window"](d)["id"]}]'
            F['sway'](d, window, 'resize set 1200 750, move position center')
            scroll_details(d, 2)
            F['push'](d, 'choose-shader-only', 'Shader only')
            F['push'](d, 'expand-brightness', 'Brightness')
            F['push'](d, 'edit-brightness', '100')
            d.run('wtype', '-s', '150', '-k', 'End', '-k', 'BackSpace', '-k', 'BackSpace', '-k', 'BackSpace', '60')
            check_live('live-recipe-brightness', 60, 'Cyan', (0, 153, 153))
            F['push'](d, 'reset-brightness', 'Reset to 100%')
            F['push'](d, 'collapse-brightness', 'Brightness')
            # The next check samples the preview itself, not just the peer output.
            scroll_details(d, -4)
            choose('select-combined', 'Magenta')
            check_live('live-shader-and-reset', 100, 'Magenta', F['COLORS']['Magenta'])
            F['sway'](d, window, 'resize set 900 650, move position center')

            F['push'](d, 'stop-synthetic-mic', 'Stop microphone & pause wallpaper')
            until('microphone and renderer stopped', lambda: not live(mic_child) and not streams())
            choose('select-after-mic-pause', 'Magenta')
            scroll_details(d, 2)
            F['push'](d, 'select-off-while-paused', 'Off')
            apply_color('apply-off-from-mic-pause', 'Magenta')
            child = renderer(owner, '--no-audio', output=None)
            pids.append(child)
            raw = saved.read_bytes()

            # Quiet is discoverable without scrolling a shader workspace.
            F['push'](d, 'open-app-settings', 'App Settings')
            F['push'](d, 'turn-on-quiet', 'Turn on Quiet mode')
            until('Quiet stopped the saved wallpaper', lambda: not live(child) and not streams())
            S['status'](d, 'quiet-banner', 'Quiet mode is on')
            F['push'](d, 'return-to-wallpaper-from-quiet', 'Wallpaper')
            F['push'](d, 'exit-quiet-and-resume', 'Turn off Quiet mode & Resume')
            child = renderer(owner, '--no-audio', output=None)
            pids.append(child)
            F['pixels'](d, 'resumed-saved-wallpaper', F['PEER'], F['COLORS']['Magenta'])
            require(saved.read_bytes() == raw and not streams(),
                    'exiting Quiet rewrote the profile or opened a recorder')

            def quiet_current_wallpaper(label):
                F['push'](d, label + '-settings', 'App Settings')
                F['push'](d, label + '-on', 'Turn on Quiet mode')
                until('Quiet stopped the renderer', lambda: not live(child) and not streams())
                S['status'](d, label + '-banner', 'Quiet mode is on')

            quiet = saved.parent / 'quiet-mode'
            quiet_current_wallpaper('quiet-before-apply')
            F['push'](d, 'wallpaper-before-quiet-apply', 'Wallpaper')
            F['push'](d, 'select-cyan-in-quiet', 'Cyan')
            require(quiet.read_text() == 'on\n' and not wallpaper_children(owner) and not streams(),
                    'selecting a draft in Quiet started playback or exited Quiet')
            before = quiet.stat()
            with (saved.parent / '.playback-transaction.lock').open('rb') as gate:
                fcntl.flock(gate, fcntl.LOCK_EX | fcntl.LOCK_NB)
                F['push'](d, 'apply-from-quiet-while-busy', 'Apply (exit Quiet)')
                S['status'](d, 'apply-from-quiet-busy-status', 'Another wallpaper transaction')
                require(quiet.read_text() == 'on\n' and os.path.samestat(before, quiet.stat())
                        and saved.read_bytes() == raw and not wallpaper_children(owner) and not streams(),
                        'busy Apply changed Quiet, rewrote the profile, or started playback')
            F['push'](d, 'exit-quiet-and-apply', 'Apply (exit Quiet)')
            expect_color('apply-from-quiet', 'Cyan')
            child = renderer(owner, '--no-audio', output=None)
            pids.append(child)
            raw = saved.read_bytes()
            require(quiet.read_text() == 'off\n' and not streams(),
                    'explicit Apply did not exit Quiet silently')

            quiet_current_wallpaper('quiet-before-restart')
            quit(owner, child)
            owner = launch('restart-in-quiet')
            pids.append(owner)
            S['status'](d, 'restarted-quiet-banner', 'Quiet mode is on')
            require(quiet.read_text() == 'on\n' and not wallpaper_children(owner) and not streams(),
                    'reopening Settings started playback or exited Quiet')
            F['push'](d, 'exit-quiet-and-resume-from-idle', 'Turn off Quiet mode & Resume')
            child = renderer(owner, '--no-audio', output=None)
            pids.append(child)
            F['pixels'](d, 'resumed-idle-wallpaper', F['PEER'], F['COLORS']['Cyan'])
            require(quiet.read_text() == 'off\n' and saved.read_bytes() == raw and not streams(),
                    'resuming the saved wallpaper from Idle rewrote it or opened a recorder')

            # Save a real confirmed scene, keep editor shortcuts out of the
            # scene name field, and recall it after a complete app restart.
            F['push'](d, 'wallpaper-before-scene', 'Wallpaper')
            click_scene_widget(d, 'open-scenes', ['scenes'])
            click_scene_widget(d, 'focus-scene-name', ['scene', 'name'])
            d.run('wtype', '-s', '150', '-d', '55', 'Night Shift', '-s', '150')
            ctrl_key(d, 'p')
            F['push'](d, 'save-scene', 'Save Scene')
            scene_file = saved.with_name('scenes.toml')
            def saved_scene():
                if scene_file.is_file():
                    scenes = tomllib.loads(scene_file.read_text())['scenes']
                    return scenes[0] if len(scenes) == 1 else None
            scene = until('scene persisted', saved_scene)
            prior = tomllib.loads(raw.decode())
            require(scene['name'] == 'Night Shift', f"wrong scene name: {scene['name']!r}")
            require(scene_file.stat().st_mode & 0o777 == 0o600, 'Scenes file is not private')
            require(saved.read_bytes() == raw and wallpaper_children(owner) == [child],
                    'scene save rewrote launcher or Ctrl+P interrupted playback while typing')
            (d.logs / 'scenes.toml').write_bytes(scene_file.read_bytes())
            if a.with_tray:
                until('saved scene appears in tray', lambda: tray_action('Scene: Night Shift'))
            quiet_current_wallpaper('quiet-before-scene-recall')
            quit(owner, child)
            if a.with_tray:
                # Prepare a microphone scene without starting a recording.
                silent_scene = scene_file.read_text()
                voice_scene = silent_scene.replace(
                    'name = "Night Shift"', 'name = "Voice Check"').replace(
                    'mode = "off"', 'mode = "microphone"')
                # Keep the original Night Shift first for the existing recall
                # journey; its playlist successors are Voice Check and Zenith.
                alternate_scene = silent_scene.replace('name = "Night Shift"', 'name = "Zenith Shift"').replace(
                    str(lib / 'Cyan.glsl'), str(shader)).replace(cyan.decode(), magenta.decode())
                require(alternate_scene != silent_scene and magenta.decode() in alternate_scene, 'failed to build alternate scene')
                scene_file.write_text(silent_scene + '\n' + voice_scene + '\n' + alternate_scene)
                # One minute is a supported hand-edited interval; leave auto
                # disabled until after the existing scene tests finish.
                preferences = saved.with_name('render-preferences.toml')
                with preferences.open('a' if preferences.exists() else 'w') as config:
                    if config.tell() == 0:
                        config.write('version = 1\n')
                    config.write('\n[playlist]\nenabled = false\nsource = "scenes"\ninterval_minutes = 1\n')
                preferences.chmod(0o600)
            owner = launch('restart-with-scene')
            pids.append(owner)
            S['status'](d, 'scene-restart-quiet-banner', 'Quiet mode is on')
            require(quiet.read_text() == 'on\n' and not wallpaper_children(owner) and saved.read_bytes() == raw,
                    'reopening a saved scene started playback, exited Quiet, or rewrote launcher')
            if a.with_tray:
                disabled = until('scene disabled in Quiet', lambda: tray_action('Scene: Night Shift', enabled=False))
                d.run(*disabled)
                d.run(*until('playlist disabled in Quiet', lambda: tray_action('Next in Playlist', enabled=False)))
                require(quiet.read_text() == 'on\n' and not wallpaper_children(owner) and not streams(),
                        'disabled tray Scene or Playlist bypassed Quiet')
            click_scene_widget(d, 'reopen-scenes', ['scenes'])
            click_scene_widget(d, 'recall-scene', ['load', 'apply', 'exit', 'quiet'])
            expect_color('scene-recall', 'Cyan')
            child = renderer(owner, '--no-audio', output=None)
            pids.append(child)
            raw = saved.read_bytes()
            prior['revision'] += 1
            require(tomllib.loads(raw.decode()) == prior and quiet.read_text() == 'off\n' and not streams(),
                    'scene recall did not use the exact saved snapshot')
            ctrl_key(d, 'p')
            until('Ctrl+P reaps the renderer', lambda: not live(child))
            S['status'](d, 'scene-keyboard-pause', 'Resume wallpaper')
            ctrl_key(d, 'p')
            child = renderer(owner, '--no-audio', output=None)
            pids.append(child)
            require(saved.read_bytes() == raw, 'keyboard pause/resume rewrote the launcher')
            receipt(d, 'scene save/reopen/recall and Ctrl+P', revision=prior['revision'],
                    private=True, launcher_sha256=hashlib.sha256(raw).hexdigest())
            if a.with_tray:
                hide = lambda: d.run('wtype', '-M', 'alt', '-k', 'F4', '-m', 'alt')
                with A['watch'](d, 'tray-scenes-silent', silent=True):
                    hide()
                    until('Settings hidden before microphone scene', lambda: not F['toplevels'](d))
                    d.run(*until('microphone scene loaded in tray', lambda: tray_action('Scene: Voice Check')))
                    F['window'](d, owner)
                    S['status'](d, 'tray-mic-consent', 'Allow microphone capture for this wallpaper?')
                    require(saved.read_bytes() == raw and wallpaper_children(owner) == [child] and not streams(),
                            'tray microphone scene started capture or changed wallpaper before confirmation')
                    F['push'](d, 'tray-mic-cancel', 'Cancel')
                    hide()
                    until('Settings hidden before silent scene', lambda: not F['toplevels'](d))
                    d.run(*until('silent scene enabled', lambda: tray_action('Scene: Night Shift')))
                    prior['revision'] += 1
                    until('tray recall confirmed', lambda: tomllib.loads(saved.read_text()) == prior)
                    raw = saved.read_bytes()
                    child = renderer(owner, '--no-audio', output=None)
                    pids.append(child)
                    require(not F['toplevels'](d) and not streams(), 'silent tray scene opened Settings or capture')
                    d.run(*until('open settings tray item', lambda: tray_action('Open settings')))
                    F['window'](d, owner)
                receipt(d, 'tray scenes load, respect Quiet, ask for microphone, and recall while hidden',
                        revision=prior['revision'], file=str(scene_file))

                with A['watch'](d, 'tray-playlist-silent', silent=True):
                    hide()
                    until('Settings hidden before playlist Next', lambda: not F['toplevels'](d))
                    next_in_tray = lambda: d.run(*until('playlist Next enabled', lambda: tray_action('Next in Playlist')))
                    next_in_tray()  # Night Shift -> Voice Check (consent required).
                    F['window'](d, owner)
                    S['status'](d, 'playlist-mic-consent', 'Allow microphone capture for this wallpaper?')
                    require(saved.read_bytes() == raw and wallpaper_children(owner) == [child] and not streams(),
                            'playlist Next started a microphone scene without consent')
                    F['push'](d, 'playlist-mic-cancel', 'Cancel')
                    hide()
                    until('Settings hidden before silent playlist Next', lambda: not F['toplevels'](d))
                    next_in_tray()  # Cancelled Voice Check -> Zenith Shift.
                    F['pixels'](d, 'playlist-tray-magenta', F['PEER'], F['COLORS']['Magenta'])
                    until('silent playlist Next committed', lambda: tomllib.loads(saved.read_text())['revision'] == prior['revision'] + 1)
                    require(not F['toplevels'](d) and wallpaper_children(owner) == [child],
                            'same-engine playlist switch opened Settings or replaced the renderer')
                    d.run(*until('open playlist settings', lambda: tray_action('Open settings')))
                    F['window'](d, owner)
                    F['push'](d, 'open-playlist-card', 'Auto-Cycle Playlist')
                    F['push'](d, 'playlist-next-now', 'Next now')  # Zenith Shift -> Night Shift.
                    expect_color('playlist-next-now-cyan', 'Cyan')
                    require(wallpaper_children(owner) == [child], 'Next now did not hot-swap the shader')

                    ctrl_key(d, 'p')
                    until('playlist pause reaped wallpaper', lambda: not live(child))
                    d.run(*until('playlist disabled during pause', lambda: tray_action('Next in Playlist', enabled=False)))
                    paused = saved.read_bytes()
                    F['push'](d, 'enable-playlist-rotation', 'Enable auto-cycle')
                    until('enabled playlist preference persisted', lambda: tomllib.loads(preferences.read_text())['playlist'] ==
                          dict(enabled=True, source='scenes', interval_minutes=1))
                    require(saved.read_bytes() == paused and not wallpaper_children(owner),
                            'enabling playlist during pause started or rewrote wallpaper')
                    began = time.monotonic()
                    ctrl_key(d, 'p')
                    child = renderer(owner, '--no-audio', output=None)
                    pids.append(child)
                    hide()
                    until('Settings hidden for automatic rotation', lambda: not F['toplevels'](d))
                    def auto_rotated():
                        data = tomllib.loads(saved.read_text())
                        return data['revision'] == prior['revision'] + 3 and data
                    automatic = until('one-minute playlist rotated past the microphone scene', auto_rotated, timeout=80)
                    elapsed = time.monotonic() - began
                    F['pixels'](d, 'playlist-auto-magenta', F['PEER'], F['COLORS']['Magenta'])
                    require(elapsed >= 59 and wallpaper_children(owner) == [child] and
                            not F['toplevels'](d) and not streams(), 'automatic rotation was early, replaced the renderer, or opened capture/Settings')
                    raw = saved.read_bytes()
                    d.run(*until('reopen Settings after auto-cycle', lambda: tray_action('Open settings')))
                    F['window'](d, owner)
                receipt(d, 'playlist Next, Pause, Quiet, microphone consent and automatic hot-swap verified',
                        revision=automatic['revision'], elapsed_seconds=round(elapsed, 2), renderer=child)
        quit(owner, child)
    if a.with_tray:
        until('item removed', lambda: items() == [])
    require(not (d.config / 'autostart').exists(), 'unexpected autostart')
    profile_cmd('remove', a.package)
    require(not any((profile / path).exists() for path in installed) and not manifest()['elements'],
            'profile removal left the package installed')
    require(saved.read_bytes() == raw and shader.exists(), 'removal damaged user files')
    receipt(d, 'temp profile removed', manifest=manifest(), shader=str(shader), profile_sha256=hashlib.sha256(raw).hexdigest())
    return pids + [p.pid for p in d.children.values()]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for k in ('package', 'renderer', 'egl-vendor', 'vulkan-icd'):
        p.add_argument('--'+k, type=lambda s: Path(s).resolve(strict=True), required=k in ('package', 'renderer'))
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--with-tray', action='store_true')
    p.add_argument('--legacy-auto-restore', action='store_true',
                   help='exercise the historical bring-up package, not RunePaper startup acceptance')
    p.add_argument('--quickshell', type=Path, help='use Quickshell instead of Swaybar with --with-tray')
    a = p.parse_args()
    logs = a.evidence.resolve()
    logs.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-') as tmp, contextlib.ExitStack() as stack:
        stack.callback(reap)
        d = F['Desktop'](Path(tmp), logs, a)
        # Keep CPU Mesa from starving OCR and virtual input in parallel builds.
        if a.egl_vendor or a.vulkan_icd:
            d.env['LP_NUM_THREADS'] = '2'
        pids = test(d, stack, Path(tmp) / 'profile')
    F['SHARED']['checkpoint']()
    require(not any(map(live, pids)) and not Path(tmp).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: desktop package', tray=a.with_tray, stopped=pids, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
