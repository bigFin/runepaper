#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Exercise RunePaper and the independent paperx package on private Sway."""
import argparse
import concurrent.futures
import contextlib
import ctypes
import hashlib
import json
import os
from pathlib import Path
import runpy
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time
import tomllib

P = runpy.run_path(str(Path(__file__).with_name('pipes-package.py')))
F, S, package = (P[k] for k in ('F', 'S', 'package'))
A = package['A']
until, require, push, receipt = (F[k] for k in ('until', 'require', 'push', 'receipt'))
PEER = F['PEER']


def gone(pids):
    return not any(Path('/proc', str(pid)).exists() for pid in pids)


def producer(d, paperx_pid, hack):
    def pair():
        rows = {}
        try:
            pids = package['descendants'](paperx_pid)
        except (FileNotFoundError, ProcessLookupError):
            return None
        for pid in pids:
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                rows[(Path('/proc', str(pid)) / 'exe').resolve(strict=True).name] = pid
        if 'Xvfb' in rows and hack in rows:
            return set(rows.values())
    return until(f'paperx {paperx_pid} owns an Xvfb and {hack}', pair)


def animated(d, label):
    hashes = set()

    def frames():
        _, _, pixels, ppm = F['frame'](d, PEER)
        if len(set(pixels)) >= 8:
            hashes.add(hashlib.sha256(pixels).hexdigest())
            if len(hashes) >= 2:
                (d.logs / f'{label}.ppm').write_bytes(ppm)
                return sorted(hashes)
    receipt(d, label, output=PEER, frame_hashes=until('two different non-uniform wallpaper frames', frames))


def swap_with_continuity_samples(d, confirm):
    stop = threading.Event()
    started = threading.Event()

    def sample():
        count = 0
        while not stop.is_set():
            # Do not use F['frame'] here: that helper changes d.output for
            # screenshots, and the main thread needs its Settings output.
            ppm = d.run('grim', '-t', 'ppm', '-o', PEER, '-')
            _, rgb = ppm.split(b'\n255\n', 1)
            require(any(rgb), 'wallpaper flashed to the bare black background during HACK')
            count += 1
            started.set()
        return count

    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
        samples = pool.submit(sample)
        try:
            require(started.wait(timeout=4), 'could not sample the running wallpaper')
            push(d, 'apply-attraction', 'Apply wallpaper')
            confirm()
        finally:
            stop.set()
        count = samples.result()
    require(count >= 2, f'not enough continuity samples: {count}')
    return count


def read_exact(fd, size, timeout=8):
    data = bytearray()
    end = time.monotonic() + timeout
    while len(data) < size:
        require(select.select([fd], [], [], max(0, end - time.monotonic()))[0], 'preview pipe timed out')
        chunk = os.read(fd, size - len(data))
        require(chunk, 'paperx preview pipe closed early')
        data.extend(chunk)
    return bytes(data)


def external_preview(d, child_env):
    with (d.logs / 'raw-preview.log').open('wb') as errors, subprocess.Popen(
        [d.args.paperx, '--preview-live', '--hack', 'glmatrix', '--width', '384', '--height', '216', '--fps', '20'],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=errors, env=child_env, cwd=d.cwd,
    ) as child:
        observed = {child.pid}
        try:
            fd = child.stdout.fileno()
            header = b'paperx-live/1 384 216 rgba8\n'
            require(read_exact(fd, len(header)) == header, 'bad preview header')
            observed |= producer(d, child.pid, 'glmatrix')
            hashes = set()
            for _ in range(5):
                frame = read_exact(fd, 384 * 216 * 4)
                require(frame[3::4] == b'\xff' * (384 * 216), 'expected opaque RGBA8')
                hashes.add(hashlib.sha256(frame).hexdigest())
            require(len(hashes) > 1, 'paperx returned repeated frames')
        finally:
            child.terminate()
            try:
                code = child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                child.kill()
                raise
        require(code == 0 and gone(observed), 'raw preview did not reap its children before teardown')
        receipt(d, 'raw paperx preview animated and reaped', frame_hashes=sorted(hashes), stopped=sorted(observed))
        return observed


def scene(d, name, label):
    def locate():
        for enlarge in (False, True):
            lines = F['read_ui'](d, label, enlarge=enlarge)
            for line in lines:
                if ' '.join(w['text'] for w in line).strip().casefold() != name.casefold():
                    continue
                y = int(line[0]['top'])
                for row in lines:
                    for i, word in enumerate(row):
                        if (word['text'].casefold() != 'load' or not 8 < int(word['top']) - y < 45
                                or abs(int(word['left']) - int(line[0]['left'])) > 30):
                            continue
                        if i + 2 < len(row) and row[i + 2]['text'].casefold() == 'apply':
                            return int(row[i + 2]['left']), int(word['top']) + int(word['height']) // 2
    point = until(f'Load & Apply on scene {name}', locate)
    F['click'](d, *point)
    receipt(d, label, control=name, click=point)


def local_glsl(d, library, profile, previous):
    click_words = package['click_scene_widget']
    push(d, 'local-for-import', 'Local')
    click_words(d, 'open-import', ['import', 'glsl'])
    # Wait for the panel and its Shader name focus before sending input.
    S['status'](d, 'import-panel-open', 'Shader name')
    name = 'Imported Display'
    with d.process('copy-import-name', 'wl-copy', '--foreground', '--type', 'text/plain;charset=utf-8', name, service=False):
        until('private clipboard shader name', lambda: d.run('wl-paste', '--no-newline', check=False) == name.encode())
        package['ctrl_key'](d, 'v')
        S['status'](d, 'import-name-entered', name)

    def locate():
        for mask, enlarge in ((False, True), (False, False), (True, True)):
            for line in F['read_ui'](d, 'paste-field', mask, enlarge):
                if ' '.join(w['text'] for w in line).strip('.:').casefold() == 'paste glsl':
                    return int(line[0]['left']) + 16, int(line[0]['top']) + 35
    paste_point = until('multiline Paste GLSL field', locate)

    def paste(value, label, accepted):
        F['click'](d, *paste_point)
        with d.process(label, 'wl-copy', '--foreground', '--type', 'text/plain;charset=utf-8', value, service=False):
            until('private clipboard value', lambda: d.run('wl-paste', '--no-newline', check=False) == value.encode())
            package['ctrl_key'](d, 'a')
            package['ctrl_key'](d, 'v')
            # Tab leaves the multiline editor for Validate & Save GLSL.
            d.run('wtype', '-s', '120', '-k', 'Tab', '-s', '150', '-k', 'Return', '-s', '150')
            # Keep the Wayland clipboard owner alive through the asynchronous
            # read and validation, including on a busy compositor.
            try:
                accepted()
            except F['Failure']:
                _, _, _, ppm = F['frame'](d, F['TARGET'])
                (d.logs / f'{label}-last.ppm').write_bytes(ppm)
                raise

    dest = library / 'imported-display.glsl'
    paste('void mainImage(out vec4 c, in vec2 p) { c = noSuchColor; }\n', 'paste-invalid-glsl',
          lambda: S['status'](d, 'import-compiler-diagnostic', 'Invalid GLSL'))
    require(not dest.exists(), 'invalid GLSL was saved')
    package['scroll_details'](d, -16)
    good = (S['SPIKE'] / 'shaders/Magenta field.glsl').read_text()
    paste(good, 'paste-valid-glsl',
          lambda: until('atomic shader publication', lambda: dest.exists() and dest.read_bytes() == good.encode()))
    S['status'](d, 'import-selected', 'Draft: imported-display')
    def previewed():
        _, _, pixels, ppm = F['frame'](d, F['TARGET'])
        if pixels.count(b'\xff\x00\xff') >= 5000:
            (d.logs / 'import-preview.ppm').write_bytes(ppm)
            return True
    until('imported shader produced a magenta preview', previewed)
    require(profile.read_bytes() == previous, 'import changed the saved wallpaper without Apply')
    receipt(d, 'local GLSL failure and recovery', filename=dest.name, digest=hashlib.sha256(dest.read_bytes()).hexdigest())


def shadertoy_handler(d):
    # The real packaged gio hands off to this private default HTTPS handler.
    # It records argv and exits; no browser or HTTP client is started.
    result = d.logs / 'shadertoy-handoff.json'
    d.env.update(XDG_DATA_DIRS=str(d.cwd), XDG_CONFIG_DIRS=str(d.cwd))
    handler = d.root / 'capture-uri'
    handler.write_text(f'#!{sys.executable}\nimport json, sys\nfrom pathlib import Path\n'
                       f'p = Path({str(result)!r})\n'
                       'staged = p.with_suffix(".tmp")\n'
                       'staged.write_text(json.dumps(sys.argv[1:]))\nstaged.replace(p)\n')
    handler.chmod(0o700)
    apps = Path(d.env['XDG_DATA_HOME']) / 'applications'
    apps.mkdir(parents=True)
    (apps / 'capture-uri.desktop').write_text(
        '[Desktop Entry]\nType=Application\nName=Private HTTPS handler\n'
        f'Exec={handler} %u\nNoDisplay=true\nMimeType=x-scheme-handler/https;\n')
    (d.config / 'mimeapps.list').write_text('[Default Applications]\nx-scheme-handler/https=capture-uri.desktop;\n')
    return result


def tray_action(d, label):
    watcher = 'org.kde.StatusNotifierWatcher'
    bus = ('busctl', '--address=' + d.env['DBUS_SESSION_BUS_ADDRESS'], '--json=short', '--auto-start=no')
    def action():
        out = d.run(*bus, 'get-property', watcher, '/StatusNotifierWatcher', watcher,
                    'RegisteredStatusNotifierItems', check=False)
        items = json.loads(out)['data'] if out else []
        if len(items) != 1:
            return None
        service, _, obj = items[0].partition('/')
        path = json.loads(d.run(*bus, 'get-property', service, '/' + (obj or 'StatusNotifierItem'),
                                'org.kde.StatusNotifierItem', 'Menu'))['data']
        command = (*bus, 'call', service, path, 'com.canonical.dbusmenu')
        layout = json.loads(d.run(*command, 'GetLayout', 'iias', '0', '1', '0'))['data'][1]
        for node in layout[2]:
            item, props, _ = node['data']
            if props.get('label', {}).get('data') == label and props.get('enabled', {}).get('data', True):
                return (*command, 'Event', 'isvu', str(item), 'clicked', 'i', '0', '0')
    return until('enabled tray action: ' + label, action)


def warm_teardown(d, stack):
    """Hold both candidate X servers before first frame and interrupt the real HACK."""
    F['start'](d, stack)
    stack.enter_context(d.process('swaybar', 'swaybar', '-b', 'smoke', '-s', d.env['SWAYSOCK']))
    cli = d.args.package / 'bin/papertoy-desktop'
    extra = {**F['renderer_env'](d), 'RUNEPAPER_PAPERX': str(d.args.paperx), 'LP_NUM_THREADS': '2'}
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)

    def named_children(pid, name):
        found = set()
        for child in package['direct'](pid):
            try:
                if (Path('/proc', str(child)) / 'exe').resolve(strict=True).name == name:
                    found.add(child)
            except (FileNotFoundError, ProcessLookupError):
                continue
        return found

    def process_details(pids):
        details = {}
        for child in sorted(pids):
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                stat = Path('/proc', str(child), 'stat').read_text()
                comm, _, rest = stat.rpartition(') ')
                state, ppid, *_ = rest.split()
                details[child] = [comm.partition('(')[2], state, int(ppid)]
        return details

    for transition, button in [('pause', 'Pause wallpaper'), ('quiet', 'Turn on Quiet mode'),
                               ('quit', 'Quit Papertoy Desktop')]:
        profile_dir = d.root / ('profile-' + transition)
        profile = profile_dir / 'launcher.toml'
        baseline = package['descendants'](os.getpid())
        with d.process('settings-' + transition, cli, '--profile-dir', profile_dir, extra=extra, service=False) as app:
            F['window'](d, app.pid)
            package['click_scene_widget'](d, transition + '-paperx', ['xscreensaver', 'paperx'])
            push(d, transition + '-apply-initial', 'Apply wallpaper')
            def active_wallpaper():
                return next((row for row in P['engine_children'](app.pid, d.args.paperx)
                             if '--status-fd' in row[2]), None)
            wallpaper = until('shared paperx wallpaper', active_wallpaper)
            pid = wallpaper[0]
            require('--output' not in wallpaper[2], 'expected paperx on both outputs')
            until('initial confirmation', profile.is_file)
            original = profile.read_bytes()
            active_x = until('both current X servers', lambda: rows if len(rows := named_children(pid, 'Xvfb')) == 2 else None)
            until('both current hacks', lambda: len(named_children(pid, 'glmatrix')) == 2)
            package['click_scene_widget'](d, transition + '-hack-search', ['search', 'hacks'])
            d.run('wtype', '-s', '150', '-d', '30', 'points attract each other', '-s', '150')
            push(d, transition + '-select-attraction', 'Attraction')
            stop_command = tray_action(d, button)
            held = set()
            sampled = package['descendants'](app.pid)
            # The initial GLSL draft can start a bubblewrap preview before the
            # paperx tab opens. Track any already-adopted sandbox zombie as a
            # baseline, not as a descendant of the pending paperx update.
            baseline |= {child for child, state in process_details(package['direct'](os.getpid())).items()
                         if state == ['bwrap', 'Z', os.getpid()]}
            watching = threading.Event()
            watching.set()

            def catch_warm_servers():
                while watching.is_set() and len(held) < 2:
                    for new in named_children(pid, 'Xvfb') - active_x - held:
                        try:
                            os.kill(new, signal.SIGSTOP)
                        except ProcessLookupError:
                            continue
                        held.add(new)
                    time.sleep(.003)

            try:
                with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
                    sampler = pool.submit(catch_warm_servers)
                    try:
                        push(d, transition + '-start-hack', 'Apply wallpaper')
                        until('two warming Xvfb held before promotion', lambda: len(held) == 2)
                    finally:
                        watching.clear()
                    sampler.result()
                sampled |= package['descendants'](app.pid)
                require(len(named_children(pid, 'Xvfb')) == 4 and named_children(pid, 'glmatrix'),
                        'expected current producers plus warm sessions')
                require(profile.read_bytes() == original, 'HACK saved before the stop action')
                receipt(d, transition + '-warm-hack-in-flight', paperx=pid, current=sorted(active_x),
                        warming=sorted(held), observed=sorted(sampled))
                d.run(*stop_command)
                if transition == 'quit':
                    require(app.wait(timeout=8) == 0, 'Quit failed during warm HACK')
                else:
                    tray_action(d, 'Resume wallpaper' if transition == 'pause' else 'Turn off Quiet mode')
                until('all hack descendants gone before fixture cleanup', lambda: gone(sampled))
                # Zombies also still have /proc entries. Any unobserved child
                # orphaned by the renderer is adopted by this fixture's subreaper.
                survivors = package['descendants'](os.getpid()) - baseline - ({app.pid} if transition != 'quit' else set())
                details = process_details(survivors)
                require(not details, f'unreaped or surviving descendants before fixture cleanup: {details}')
                require(profile.read_bytes() == original, 'interrupted HACK changed the saved assignment')
                receipt(d, 'PASS: warm HACK ' + transition, stopped=sorted(sampled), live_or_zombie=0)
            finally:
                for target in held:
                    with contextlib.suppress(ProcessLookupError):
                        os.kill(target, signal.SIGCONT)
            if transition != 'quit':
                d.run(*tray_action(d, 'Quit Papertoy Desktop'))
                require(app.wait(timeout=8) == 0, 'final Quit failed')


def test(d, stack):
    F['start'](d, stack)
    A['private_audio'](d, stack, virtual_sources=True)
    d.env['LP_NUM_THREADS'] = '2'
    extra = {**F['renderer_env'](d), 'RUNEPAPER_PAPERX': str(d.args.paperx)}
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    child_env = {**d.env, **extra}
    for key in ('WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'DISPLAY'):
        child_env.pop(key, None)
    listing = subprocess.run([d.args.paperx, '--list-hacks'], env=child_env, stdin=subprocess.DEVNULL,
                             capture_output=True, text=True, timeout=3, check=True).stdout
    rows = [line.split('\t', 2) for line in listing.splitlines()]
    ids = [row[0] for row in rows]
    require(len(ids) == len(set(ids)) == 242 and ids == sorted(ids), 'expected sorted catalog of 242 unique hacks')
    require(all(len(row) == 3 and row[0] and row[1] for row in rows), 'incomplete catalog entry')
    (d.logs / 'catalog.tsv').write_text(listing)
    observed = external_preview(d, child_env)
    cli = d.args.package / 'bin/papertoy-desktop'
    file = d.config / 'papertoy/launcher.toml'
    scenes = file.with_name('scenes.toml')
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    uri_receipt = shadertoy_handler(d)
    (library / 'Magenta.glsl').write_bytes((S['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes())
    bare = F['pixels'](d, 'bare', PEER)
    click_words = package['click_scene_widget']

    with A['watch'](d, 'paperx-silent', silent=True), d.process(
        'settings', cli, '--output', PEER, extra=extra, service=False,
    ) as owner:
        F['window'](d, owner.pid)
        observed.add(owner.pid)

        def paperx(flag, hack=None):
            return next((row for row in P['engine_children'](owner.pid, d.args.paperx)
                         if flag in row[2] and (hack is None or row[2][row[2].index('--hack') + 1] == hack)), None)

        def confirm(revision, kind, hack=None, fps=30, scale=.75):
            def saved():
                if file.is_file():
                    doc = tomllib.loads(file.read_text())
                    if doc['revision'] == revision:
                        return doc
            doc = until(f'confirmed profile revision {revision}', saved)
            profile = doc['last_confirmed']
            if doc['version'] == 1:
                require(kind == 'paper-toy' and profile['shader_path'].endswith('/Magenta.glsl'), str(doc))
                return doc
            engine = profile['engine']
            require(engine['kind'] == kind, f'unexpected saved engine: {engine}')
            if hack:
                require(engine['settings'] == {'hack': hack, 'fps': fps, 'render_scale': scale}, str(engine))
            return doc

        def save_scene(name, count):
            click_words(d, f'focus-name-{count}', ['scene', 'name'])
            d.run('wtype', '-s', '150', '-d', '50', name, '-s', '150')
            push(d, f'save-scene-{count}', 'Save Scene')
            def saved():
                if scenes.is_file():
                    entries = tomllib.loads(scenes.read_text())['scenes']
                    if len(entries) == count:
                        return next((row for row in entries if row['name'] == name), None)
            return until(f'saved scene {name}', saved)

        click_words(d, 'engine-paperx', ['xscreensaver', 'paperx'])
        preview = until('Settings owns glmatrix preview', lambda: paperx('--preview-live', 'glmatrix'))
        preview_pids = {preview[0]} | producer(d, preview[0], 'glmatrix')
        observed |= preview_pids
        package['scroll_details'](d, 9)
        S['status'](d, 'preview-visible', 'Silent; wallpaper unchanged')
        package['scroll_details'](d, -9)
        receipt(d, 'Settings consumed live frames', preview=preview[0], producers=sorted(preview_pids - {preview[0]}))
        push(d, 'apply-glmatrix', 'Apply wallpaper')
        confirm(1, 'paperx', 'glmatrix')
        initial = until('owned wallpaper paperx', lambda: paperx('--status-fd', 'glmatrix'))
        live = initial[0]
        require('--live-control' in initial[2] and initial[2][initial[2].index('--output') + 1] == PEER, str(initial))
        first_producer = producer(d, live, 'glmatrix')
        observed |= {live} | first_producer
        animated(d, 'glmatrix-wallpaper')
        receipt(d, 'paperx wallpaper applied', pid=live, argv=initial[2], producers=sorted(first_producer))

        package['scroll_details'](d, 9)
        P['type_field_below'](d, 'round6-paperx-fps', 'FPS', '20', offset=36)
        push(d, 'apply-paperx-fps', 'Apply wallpaper')
        confirm(2, 'paperx', 'glmatrix', fps=20)
        require(paperx('--status-fd')[0] == live and producer(d, live, 'glmatrix') == first_producer,
                'FPS replaced the wallpaper or its producers')
        P['type_field_below'](d, 'round6-paperx-scale', 'Render scale', '50', offset=36)
        push(d, 'apply-paperx-scale', 'Apply wallpaper')
        confirm(3, 'paperx', 'glmatrix', fps=20, scale=.5)
        resized = producer(d, live, 'glmatrix')
        require(paperx('--status-fd')[0] == live and resized.isdisjoint(first_producer) and gone(first_producer),
                'SCALE restarted the wallpaper or left old producers running')
        observed |= resized
        animated(d, 'round6-paperx-resized')
        receipt(d, 'FPS kept producers; SCALE swapped only producers', pid=live,
                before=sorted(first_producer), after=sorted(resized))
        package['scroll_details'](d, -9)

        click_words(d, 'focus-hack-search', ['search', 'hacks'])
        # Match the description, not a hack name or ID.
        d.run('wtype', '-s', '150', '-d', '30', 'points attract each other', '-s', '150')
        push(d, 'select-attraction', 'Attraction')
        preview_2 = until('Settings previews attraction', lambda: paperx('--preview-live', 'attraction'))
        observed |= {preview_2[0]} | producer(d, preview_2[0], 'attraction')
        require(gone(preview_pids), 'switching hacks leaked the old preview')
        samples = swap_with_continuity_samples(d, lambda: confirm(4, 'paperx', 'attraction', fps=20, scale=.5))
        swapped = producer(d, live, 'attraction')
        require(paperx('--status-fd')[0] == live and resized.isdisjoint(swapped) and gone(resized),
                'HACK did not keep the wallpaper PID or retire the original producers')
        observed |= swapped
        animated(d, 'attraction-wallpaper')
        receipt(d, 'HACK hot-swap kept the paperx PID', pid=live, visible_samples=samples,
                first=sorted(resized), second=sorted(swapped))

        click_words(d, 'open-scenes', ['scenes'])
        p_scene = save_scene('Matrix', 1)
        require(p_scene['wallpaper']['snapshot']['engine']['kind'] == 'paperx', str(p_scene))
        push(d, 'to-local', 'Local')
        push(d, 'select-magenta', 'Magenta')
        push(d, 'apply-magenta', 'Apply wallpaper')
        confirm(5, 'paper-toy')
        F['pixels'](d, 'magenta-before-scenes', PEER, F['COLORS']['Magenta'])
        require(gone({live} | swapped), 'GLSL handoff left paperx producers')
        g_scene = save_scene('Spectrum', 2)
        require(g_scene['wallpaper']['snapshot']['engine']['kind'] == 'paper-toy', str(g_scene))
        scene(d, 'Matrix', 'recall-matrix')
        confirm(6, 'paperx', 'attraction', fps=20, scale=.5)
        recalled = until('scene-owned paperx', lambda: paperx('--status-fd', 'attraction'))
        recall_pids = {recalled[0]} | producer(d, recalled[0], 'attraction')
        observed |= recall_pids
        scene(d, 'Spectrum', 'recall-magenta')
        confirm(7, 'paper-toy')
        F['pixels'](d, 'magenta-after-scenes', PEER, F['COLORS']['Magenta'])
        require(gone(recall_pids), 'GLSL scene did not reap paperx and producers')
        receipt(d, 'Saved Scenes switched both ways', paperx=p_scene['name'], glsl=g_scene['name'])
        (d.logs / 'scenes.toml').write_bytes(scenes.read_bytes())

        scene(d, 'Matrix', 'recall-for-quit')
        confirm(8, 'paperx', 'attraction', fps=20, scale=.5)
        final = until('paperx active before Quit', lambda: paperx('--status-fd', 'attraction'))
        observed |= {final[0]} | producer(d, final[0], 'attraction')
        push(d, 'quit-paperx', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=8) == 0 and gone(observed),
                f'Quit left these PIDs before fixture cleanup: {[pid for pid in observed if not gone({pid})]}')
        F['pixels'](d, 'bare-after-quit', PEER, bare)

    before = file.read_bytes()
    with d.process('missing-paperx', cli, extra={**extra, 'RUNEPAPER_PAPERX': ''}, service=False) as owner:
        F['window'](d, owner.pid)
        S['status'](d, 'missing-optional-engine', 'XScreenSaver is unavailable')
        require(file.read_bytes() == before and not list(P['engine_children'](owner.pid, d.args.paperx)),
                'missing optional binary changed the saved profile or spawned an engine')
        local_glsl(d, library, file, before)
        package['click_scene_widget'](d, 'reopen-import', ['import', 'glsl'])
        push(d, 'open-shadertoy', 'Open Shadertoy')
        uri = until('desktop HTTPS handler ran', lambda: json.loads(uri_receipt.read_text()) if uri_receipt.exists() else None)
        require(uri == ['https://www.shadertoy.com'], f'unexpected URI handoff: {uri}')
        receipt(d, 'desktop URI opener invoked without browser/network in fixture', uri=uri[0])
        push(d, 'quit-without-paperx', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=8) == 0, 'Quit failed with missing paperx')
        observed.add(owner.pid)
    return observed


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'paperx', 'renderer', 'egl-vendor', 'vulkan-icd'):
        p.add_argument('--' + key, type=lambda v: Path(v).resolve(strict=True),
                       required=key in ('package', 'paperx', 'renderer'))
    p.add_argument('--evidence', type=Path, required=True)
    args = p.parse_args()
    args.with_tray = False
    logs = args.evidence.resolve()
    logs.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-paperx-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        d = F['Desktop'](Path(root), logs, args)
        stopped = test(d, stack) | {p.pid for p in d.children.values()}
    F['SHARED']['checkpoint']()
    require(gone(stopped) and not Path(root).exists(), 'fixture teardown incomplete')
    warm_logs = logs / 'warm-teardown'
    warm_logs.mkdir()
    args.with_tray = True
    with tempfile.TemporaryDirectory(prefix='pp-x-warm-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        warm = F['Desktop'](Path(root), warm_logs, args)
        warm_teardown(warm, stack)
        stopped |= {p.pid for p in warm.children.values()}
    require(gone(stopped) and not Path(root).exists(), 'warm fixture teardown incomplete')
    receipt(d, 'PASS: external paperx package', stopped=sorted(stopped), runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
