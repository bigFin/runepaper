#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Exercise Round 8 on a packaged RunePaper in private Sway and PipeWire."""
import argparse
import contextlib
import ctypes
import json
import os
from pathlib import Path
import runpy
import signal
import subprocess
import tempfile
import time
import tomllib
import wave

drop = runpy.run_path(str(Path(__file__).with_name('drop-package.py')))
pipes, package, F, S, A = (drop[k] for k in ('pipes', 'package', 'F', 'S', 'A'))
until, require, push, receipt = (F[k] for k in ('until', 'require', 'push', 'receipt'))
names = ('Round8 Music Player', 'Round8 Other Player')
overrides = {'PIPEWIRE_NODE': 'invalid-round8', 'PIPEWIRE_PROPS': '{}', 'PIPEWIRE_AUTOCONNECT': 'false'}


class Desktop(F['Desktop']):
    def run(self, *argv, check=True):
        if argv[0] != 'tesseract':
            return super().run(*argv, check=check)
        # OCR shares the host with software rendering and other test suites.
        # Limit its threads and give it its own deadline, not the IPC timeout.
        self.check()
        result = subprocess.run(argv, cwd=self.cwd, env={**self.env, 'OMP_THREAD_LIMIT': '1'},
                                capture_output=True, check=check, timeout=20)
        return result.stdout


def by_label(d, tag, label, *, sidebar=True, field=False):
    def normalize(word):
        return word.strip('.,:;|[]()').casefold()
    words = [normalize(word) for word in label.split()]
    def locate(sample):
        rect = F['window'](d)['rect']
        split = rect['x'] + min(310, rect['width'] // 3)
        for line in F['read_ui'](d, sample, enlarge=True):
            visible = [w for w in line if (int(w['left']) < split) == sidebar]
            labels = [normalize(w['text']) for w in visible]
            for i in range(len(visible) - len(words) + 1):
                if labels[i:i + len(words)] == words:
                    first, last = visible[i], visible[i + len(words) - 1]
                    x = int(first['left']) + 12 if field else (int(first['left']) + int(last['left']) + int(last['width'])) // 2
                    y = int(first['top']) + (25 if field else int(first['height']) // 2)
                    return x, y
    package['scroll_details'](d, -30, sidebar=sidebar)
    for attempt in range(12):
        sample = f'{tag}-{attempt}'
        time.sleep(.35)
        if point := locate(sample):
            time.sleep(.35)
            if locate(sample + '-settled') == point:
                F['click'](d, *point)
                receipt(d, tag, control=label, click=point)
                return
        package['scroll_details'](d, 3, sidebar=sidebar)
    raise F['Failure'](f'{tag}: could not find {label}')


def seed(d, label, engine):
    profile = d.root / label
    profile.mkdir(mode=0o700)
    saved = profile / 'launcher.toml'
    saved.write_text('version = 2\nrevision = 1\n[last_confirmed]\n'
                     f'selected_output = "{F["PEER"]}"\n'
                     '[last_confirmed.render]\nfps_cap = 24\n'
                     '[last_confirmed.engine]\n' + engine)
    saved.chmod(0o600)
    return profile, saved


def child(d, owner, bin_, flag):
    return until(f'{bin_.name} {flag}', lambda: drop['child_of'](owner.pid, bin_, flag))


def quit_app(d, owner, tag, *pids):
    push(d, tag, 'Quit Papertoy Desktop')
    require(owner.wait(timeout=8) == 0, f'{tag}: unclean app exit')
    require(not any(F['live'](pid) for pid in pids), f'{tag}: renderer survived Quit')
    receipt(d, tag + '-reaped', pids=pids)


def launch_args(d, profile):
    return (d.args.package / 'bin/papertoy-desktop', '--profile-dir', profile,
            '--output', F['PEER'], '--renderer', d.args.renderer,
            '--pipes-renderer', d.args.pipes, '--drop-renderer', d.args.drop)


def drop_pair(d, extra):
    pair = d.root / 'starter pair.milk2'
    offline = {**d.env, **extra, 'PIPEWIRE_RUNTIME_DIR': '/dev/null'}
    offline.pop('WAYLAND_DISPLAY')
    subprocess.run([d.args.drop, '--bundled-preset', '01-everforest-pulse.milk',
                    '--deck-b-bundled', '02-neon-vortex.milk', '--blend-mode', 'multiply',
                    '--blend-weight', '0.73', '--export-milk2', pair],
                   env=offline, stdin=subprocess.DEVNULL, check=True, timeout=6)
    png = d.logs / 'pair.png'
    subprocess.run([d.args.drop, '--milk2', pair, '--export-still-png', png,
                    '--width', '64', '--height', '48', '--frames', '4', '--test-beat'],
                   env=offline, stdin=subprocess.DEVNULL, check=True, timeout=10)
    require(png.read_bytes().startswith(b'\x89PNG\r\n\x1a\n'), 'invalid still PNG')
    frames = subprocess.run([d.args.drop, '--milk2', pair, '--speed', '1.25', '--render-frames',
                             '64x48', '--fps', '10', '--duration', '0.2', '--raw-rgba'],
                            env=offline, stdin=subprocess.DEVNULL, check=True,
                            capture_output=True, timeout=10).stdout
    require(len(frames) == 2 * 64 * 48 * 4, f'wrong frame count: {len(frames)} bytes')

    profile, saved = seed(d, 'milk2',
                          'kind = "drop"\n[last_confirmed.engine.settings]\nspeed = 1.25\n'
                          '[last_confirmed.engine.settings.preset]\nkind = "milk2"\n'
                          f'path = {json.dumps(str(pair))}\n')
    with d.process('round8-pair', *launch_args(d, profile), extra=extra, service=False) as owner:
        drop['settings_window'](d, owner)
        preview, _, preview_args = child(d, owner, d.args.drop, '--preview-live')
        require('--milk2' in preview_args and '--audio-app' not in preview_args, str(preview_args))
        push(d, 'round8-pair-apply', 'Apply wallpaper')
        pid, exe, argv = child(d, owner, d.args.drop, '--status-fd')
        until('pair confirmation', lambda: tomllib.loads(saved.read_text())['revision'] == 2)
        require('--milk2' in argv and '--speed' in argv and '--blend-mode' not in argv
                and '--blend-weight' not in argv and '--deck-b' not in argv, str(argv))
        receipt(d, 'round8-double-preset-launch', pid=pid, executable=str(exe), argv=argv)
        by_label(d, 'export-round8-pair', 'Export .milk2')
        folder = profile / 'double-presets'
        exported, = until('complete double-preset export', lambda: list(folder.glob('*.milk2')))
        (d.logs / 'exported.milk2').write_bytes(exported.read_bytes())
        require(exported.read_bytes() == pair.read_bytes(), 'embedded blend or deck bytes changed on re-export')

        raw = saved.read_bytes()
        for label, notice in [('Undo Color', 'no live color change'),
                              ('Undo Preset', 'no live preset change'),
                              ('Randomize Color', 'Randomized live color'),
                              ('Undo Color', 'Undid the last live color'),
                              ('Remash', 'Remashed the live preset'),
                              ('Undo Preset', 'Undid the last live preset')]:
            tag = 'round8-live-' + notice.lower().replace(' ', '-')
            by_label(d, tag, label)
            S['status'](d, tag + '-ack', notice)
            require(saved.read_bytes() == raw, f'{label} rewrote confirmed playback')
            require(child(d, owner, d.args.drop, '--status-fd')[0] == pid, f'{label} restarted wallpaper')
        (d.logs / 'confirmed-milk2.toml').write_bytes(raw)
        push(d, 'round8-apply-after-transient', 'Apply wallpaper')
        until('confirmed intent reapplied', lambda: tomllib.loads(saved.read_text())['revision'] == 3)
        replacement, _, _ = child(d, owner, d.args.drop, '--status-fd')
        require(replacement != pid and not F['live'](pid), 'transient renderer survived Apply')
        before, after = tomllib.loads(raw.decode()), tomllib.loads(saved.read_text())
        require(after['last_confirmed'] == before['last_confirmed'], 'reapply saved transient settings')
        quit_app(d, owner, 'quit-round8-pair', replacement, preview)
    return [owner.pid, pid, replacement, preview]


def monitor_drop(d, extra):
    key = F['PEER']
    profile = d.root / 'independent-drop'
    profile.mkdir(mode=0o700)
    saved = profile / 'launcher.toml'
    def assignment(prefix):
        root = f'{prefix}.assignments.{key}'
        return (f'[{root}.render]\nfps_cap = 24\n'
                f'[{root}.engine]\nkind = "drop"\n'
                f'[{root}.engine.settings.preset]\nkind = "mashup"\nseed = "3"\n')
    original = ('version = 3\nrevision = 1\n[last_confirmed]\nmode = "independent"\n'
                + assignment('last_confirmed'))
    saved.write_text(original)
    saved.chmod(0o600)
    scenes = profile / 'scenes.toml'
    scenes.write_text('[[scenes]]\nname = "Confirmed Mashup"\n[scenes.wallpaper]\npolicy = "independent"\n'
                      '[scenes.wallpaper.snapshot.overrides]\n' + assignment('scenes.wallpaper.snapshot'))
    scenes.chmod(0o600)
    raw_scene = scenes.read_bytes()
    stopped = []
    with d.process('round8-monitor-drop', *launch_args(d, profile), extra=extra, service=False) as owner:
        stopped.append(owner.pid)
        drop['settings_window'](d, owner)
        push(d, 'round8-monitor-resume', 'Resume wallpaper')
        pid, _, _ = child(d, owner, d.args.drop, '--status-fd')
        require(saved.read_text() == original, 'Resume rewrote independent assignments')
        for revision, button, notice in [(2, 'Randomize Color', 'Randomized live color'),
                                         (3, 'Remash', 'Remashed the live preset')]:
            tag = 'round8-monitor-' + ('apply' if revision == 2 else 'recall')
            raw = saved.read_bytes()
            by_label(d, tag + '-transient', button)
            S['status'](d, tag + '-ack', notice)
            require(saved.read_bytes() == raw and child(d, owner, d.args.drop, '--status-fd')[0] == pid,
                    'Transient action saved or restarted the independent wallpaper')
            if revision == 2:
                push(d, tag, f'Apply to {key}')
            else:
                package['scroll_details'](d, -30, sidebar=True)
                time.sleep(.65)
                package['click_scene_widget'](d, tag + '-open-scenes', ['scenes'])
                package['click_scene_widget'](d, tag, ['load', 'apply'])
            until(f'{tag} committed', lambda: tomllib.loads(saved.read_text())['revision'] == revision)
            replacement, exe, argv = child(d, owner, d.args.drop, '--status-fd')
            require(replacement != pid and not F['live'](pid), f'{tag}: transient renderer survived restoration')
            pairs = set(zip(argv, argv[1:]))
            require({('--mashup-seed', '3'), ('--output', key)} <= pairs, str(argv))
            pair = tomllib.loads(saved.read_text())['last_confirmed']['assignments'][key]
            require(pair['engine']['settings']['preset'] == {'kind': 'mashup', 'seed': '3'}
                    and scenes.read_bytes() == raw_scene, 'Restore changed confirmed preset or Scene bytes')
            receipt(d, tag + '-restored', retired=pid, pid=replacement, executable=str(exe), argv=argv)
            stopped.append(pid)
            pid = replacement
        quit_app(d, owner, 'quit-round8-monitor-drop', pid)
        stopped.append(pid)
    return stopped


def capture_graph(d, renderer_pid, app):
    graph = json.loads(d.run('pw-dump'))
    by_id = {row['id']: row.get('info', {}).get('props', {}) for row in graph
             if row['type'] == 'PipeWire:Interface:Node'}
    clients = {row['id'] for row in graph if row['type'] == 'PipeWire:Interface:Client'
               and str(row.get('info', {}).get('props', {}).get('application.process.id')) == str(renderer_pid)}
    input_nodes = [id_ for id_, props in by_id.items()
                   if props.get('media.class') == 'Stream/Input/Audio'
                   and props.get('client.id') in clients]
    edges = [(row['info']['output-node-id'], row['info']['input-node-id']) for row in graph
             if row['type'] == 'PipeWire:Interface:Link' and row['info']['input-node-id'] in input_nodes
             and row['info']['state'] == 'active']
    if len(edges) != 2:
        return
    require(all(by_id[src].get('application.name') == app for src, _ in edges),
            f'capture links to an unexpected source: {edges} {by_id}')
    return graph


def audio_app(d, extra, which, bin_, flags, preset):
    profile, saved = seed(d, 'audio-' + which, preset)
    original = saved.read_bytes()
    with d.process('audio-app-' + which, *launch_args(d, profile),
                   extra={**extra, **overrides}, service=False) as owner:
        drop['settings_window'](d, owner)
        require(saved.read_bytes() == original, 'Loading the audio draft rewrote the profile')
        if which == 'drop':
            playback = [(f'pw-play:output_{ch}', f'privacy-sink-a:playback_{ch}') for ch in ('FL', 'FR')]
            with A['watch'](d, 'round8-discovery-silent', silent=True, playback_edges=playback):
                by_label(d, 'discover-round8-apps', 'Discover live apps')
                by_label(d, 'choose-round8-app', 'Use ' + names[0])
                require(saved.read_bytes() == original, 'Choosing a playback app rewrote the profile before Apply')
        push(d, 'apply-audio-' + which, 'Apply wallpaper')
        pid, exe, argv = child(d, owner, bin_, flags)
        require(argv[argv.index('--audio-app') + 1] == names[0], str(argv))
        env = Path('/proc', str(pid), 'environ').read_bytes().split(b'\0')
        require(not any(item.partition(b'=')[0].decode('ascii', 'replace') in overrides for item in env),
                'renderer inherited a PipeWire routing override')
        require((f'PIPEWIRE_NODE={overrides["PIPEWIRE_NODE"]}').encode() in
                Path('/proc', str(owner.pid), 'environ').read_bytes().split(b'\0'),
                'fixture did not inject the PipeWire override into the controller')
        graph = until(f'{which} captures both channels of only {names[0]}', lambda: capture_graph(d, pid, names[0]), timeout=18)
        (d.logs / f'{which}-audio-graph.json').write_text(json.dumps(graph, indent=2))
        receipt(d, 'round8-audio-app-' + which, pid=pid, executable=str(exe), argv=argv)
        until('audio app saved', lambda: tomllib.loads(saved.read_text())['revision'] == 2)
        if which == 'drop':
            require('--speed' in argv and argv[argv.index('--speed') + 1] == '1.5', str(argv))
            require('--hardcut' in argv and argv[argv.index('--hardcut') + 1] == 'soft', str(argv))
            by_label(d, 'round8-drop-speed-edit', 'Speed (0.25 to 3)', sidebar=False, field=True)
            package['ctrl_key'](d, 'a')
            d.run('wtype', '-s', '150', '-d', '70', '2', '-s', '100')
            by_label(d, 'round8-drop-hardcut-edit', 'Punchy', sidebar=False)
            push(d, 'apply-round8-fx', 'Apply wallpaper')
            until('round8 FX confirmation', lambda: tomllib.loads(saved.read_text())['revision'] == 3)
            settings = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
            require(settings['speed'] == 2 and settings['hardcut'] == 'punchy', str(settings))
            require(child(d, owner, bin_, flags)[0] == pid, 'FX edit replaced the renderer')
            S['status'](d, 'round8-fx-ack', 'Confirmed MilkDrop')
        quit_app(d, owner, 'quit-audio-app-' + which, pid)
    return [owner.pid, pid]


def run(d, stack):
    F['start'](d, stack)
    d.env['LP_NUM_THREADS'] = '2'
    source_config = d.config / 'pipewire/pipewire.conf.d'
    source_config.mkdir(parents=True)
    (source_config / '10-test-source.conf').write_text(
        'context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }\n')
    A['private_audio'](d, stack)
    extra = F['renderer_env'](d)
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    with A['watch'](d, 'round8-milk2-silent', silent=True):
        stopped = drop_pair(d, extra)
    with A['watch'](d, 'round8-monitor-drop-silent', silent=True):
        stopped += monitor_drop(d, extra)
    tone = d.root / 'music.wav'
    with wave.open(str(tone), 'wb') as music:
        music.setparams((2, 2, 48000, 0, 'NONE', 'not compressed'))
        music.writeframes(b'\0' * (48000 * 4 * 240))
    players = [stack.enter_context(d.process('round8-play-' + str(i), 'pw-play', '-P',
                                                  f'{{ application.name = "{name}" }}', tone))
               for i, name in enumerate(names)]
    until('both fixture music streams', lambda: all(name in d.run('pw-dump', 'Node').decode() for name in names))
    cue = f'audio_app = "{names[0]}"\n'
    stopped += audio_app(d, extra, 'drop', d.args.drop, '--status-fd',
                         'kind = "drop"\n[last_confirmed.engine.settings]\n'
                         'speed = 1.5\nhardcut = "soft"\naudio = "system-playback"\n')
    stopped += audio_app(d, extra, 'pipes', d.args.pipes, '--status-fd',
                         'kind = "pipes"\ntheme = "jade"\njoints = "mixed"\naudio = "system-playback"\n' + cue)
    stopped += audio_app(d, extra, 'toy', d.args.renderer, '--audio-app',
                         'kind = "paper-toy"\nbrightness = 100\n'
                         '[last_confirmed.engine.content]\nkind = "glsl"\nshader_path = "/test/magenta.glsl"\n'
                         f'shader_source = {json.dumps((S["SPIKE"] / "shaders/Magenta field.glsl").read_text())}\n'
                         '[last_confirmed.engine.audio]\nmode = "system-playback"\nrecipe = "shader-only"\ncontrols = {}\n' + cue)
    return stopped + [p.pid for p in players]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'drop', 'pipes', 'renderer', 'egl-vendor', 'vulkan-icd'):
        p.add_argument('--' + key, type=lambda value: Path(value).resolve(strict=True),
                       required=key in ('package', 'drop', 'pipes', 'renderer'))
    p.add_argument('--evidence', type=Path, required=True)
    args = p.parse_args()
    args.with_tray = False
    logs = args.evidence.resolve()
    logs.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-round8-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        d = Desktop(Path(root), logs, args)
        stopped = run(d, stack) + [p.pid for p in d.children.values()]
    F['SHARED']['checkpoint']()
    require(not any(F['live'](pid) for pid in stopped) and not Path(root).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: Round 8 packaged desktop', stopped=stopped, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
