#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Exercise packaged control, feedback, and PaperX playback in private Sway."""
import argparse
import contextlib
import ctypes
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import signal
import socket
import stat
import subprocess
import time
import tempfile
import tomllib
import wave

round8 = runpy.run_path(str(Path(__file__).with_name('round8-package.py')))
frames = runpy.run_path(str(Path(__file__).with_name('community-shaders.py')))
F, A, Desktop, drop, package, until, require, push, receipt = (
    round8[k] for k in ('F', 'A', 'Desktop', 'drop', 'package', 'until', 'require', 'push', 'receipt'))
GRAPH = [('InkCurrents', 'Ink Currents'), ('MossTuring', 'Moss Turing'),
         ('PhosphorTrails', 'Phosphor Trails'), ('RippleBasin', 'Ripple Basin')]


def ctl(d, *args, via_desktop=False, error=None, retry_start=False):
    exe = d.args.package / 'bin' / ('papertoy-desktop' if via_desktop else 'runepaper-ctl')
    command = [exe, *(['ctl'] if via_desktop else []), *args]
    result = subprocess.run(command, env=d.env, text=True, capture_output=True, timeout=30)
    receipt(d, 'ctl', args=list(map(str, command)), exit=result.returncode,
             stdout=result.stdout.strip(), stderr=result.stderr.strip())
    if retry_start and result.returncode != 0 and not result.stdout and any(
            text in result.stderr for text in ('Connection refused', 'No such file or directory')):
        return None
    if error:
        require(result.returncode != 0 and json.loads(result.stdout)['error']['code'] == error,
                f'expected {error}: {result}')
        return
    require(result.returncode == 0, str(result))
    return json.loads(result.stdout) if '--json' in args else result.stdout.strip()


def status(d):
    return ctl(d, 'status', '--json')


def native_launch_args(argv):
    return argv[:argv.index('--status-fd')]


def ready(d):
    def available():
        socket_path = d.runtime / 'runepaper/control.sock'
        if socket_path.is_socket():
            result = ctl(d, 'status', '--json', retry_start=True)
            return result if result and result['ready'] else None
    return until('controller is ready on local IPC', available, timeout=30)


def quiet(dir_, contents):
    path = dir_ / 'quiet-mode'
    staging = path.with_suffix('.pending')
    staging.write_text(contents)
    staging.chmod(0o600)
    staging.replace(path)


def ctrl_profile(d):
    profile, launcher = round8['seed'](d, 'control', 'kind = "drop"\n')
    scene_file = profile / 'scenes.toml'
    scene_file.write_text(''.join(
        '[[scenes]]\n' + f'name = "{name}"\n[scenes.wallpaper]\npolicy = "legacy-named"\n'
        f'[scenes.wallpaper.snapshot]\nselected_output = "{F["PEER"]}"\n'
        '[scenes.wallpaper.snapshot.render]\nfps_cap = 24\n'
        '[scenes.wallpaper.snapshot.engine]\nkind = "drop"\n'
        f'[scenes.wallpaper.snapshot.engine.settings]\naudio = "{audio}"\n'
        for name, audio in [('Silent Decks', 'off'), ('Microphone Decks', 'microphone')]))
    scene_file.chmod(0o600)
    return profile, launcher, scene_file


def test_control(d, extra):
    profile, launcher, scenes = ctrl_profile(d)
    original_scenes = scenes.read_bytes()
    socket_path = d.runtime / 'runepaper/control.sock'
    busy_path = d.runtime / 'busy.sock'
    with socket.socket(socket.AF_UNIX) as busy, socket.socket(socket.AF_UNIX) as queued:
        busy.bind(str(busy_path))
        busy.listen(0)
        queued.connect(str(busy_path))
        result = subprocess.run([d.args.package / 'bin/runepaper-ctl', '--socket', busy_path, 'status'],
                                env=d.env, text=True, capture_output=True, timeout=3)
        require(result.returncode != 0 and 'socket is busy' in result.stderr, result)
        receipt(d, 'full listen queue rejected without waiting for a socket slot', exit=result.returncode)
    busy_path.unlink()
    pids = []
    with d.process('round9-control', *round8['launch_args'](d, profile), extra=extra, service=False) as owner:
        pids.append(owner.pid)
        drop['settings_window'](d, owner)
        info = ready(d)
        require(not info['running'] and info['quiet'] == 'off', info)
        require(stat.S_IMODE(socket_path.parent.stat().st_mode) == 0o700 and
                stat.S_IMODE(socket_path.lstat().st_mode) == 0o600, 'socket is not private')
        ctl(d, '--monitor', 'missing-display', 'status', error='UnknownMonitor')
        with socket.socket(socket.AF_UNIX) as stalled:
            stalled.connect(str(socket_path))
            stalled.sendall(b'{')
            info = ctl(d, '--socket', socket_path, '--monitor', F['PEER'], 'status', '--json', via_desktop=True)
            require(set(info['monitors']) == {F['PEER']}, info)
        ctl(d, 'scene', 'silent decks', error='SceneNotFound')
        ctl(d, 'scene', 'Microphone Decks', error='MicrophoneConsentRequired')
        require(not drop['child_of'](owner.pid, d.args.drop, '--status-fd'), 'microphone Scene started a child')
        ctl(d, 'scene', 'Silent Decks')
        pid, exe, argv = round8['child'](d, owner, d.args.drop, '--status-fd')
        pids.append(pid)
        require('--audio' not in argv, argv)
        live = status(d)['monitors'][F['PEER']]
        require(live['running'] and live['engine'] == 'paperdrop' and live['scene'] == 'Silent Decks' and
                not live['beat_clock']['locked'], live)
        saved = launcher.read_bytes()
        for args in [('next',), ('prev',), ('color-roll', '42'), ('color-undo',), ('remash', '17'), ('undo',)]:
            ctl(d, '--monitor', F['PEER'], *args)
            require(launcher.read_bytes() == saved and scenes.read_bytes() == original_scenes
                    and round8['child'](d, owner, d.args.drop, '--status-fd')[0] == pid,
                    'a live control rewrote intent or restarted the engine')
        ctl(d, 'remash', '73')
        ctl(d, 'resume')
        restored, _, restored_args = round8['child'](d, owner, d.args.drop, '--status-fd')
        require(restored != pid and not F['live'](pid) and native_launch_args(restored_args) == native_launch_args(argv)
                and launcher.read_bytes() == saved,
                'IPC Resume did not restore the already-running single PaperDrop wallpaper')
        pid = restored
        pids.append(pid)
        ctl(d, '--monitor', F['PEER'], 'toggle-pause')
        require(status(d)['paused'] and not F['live'](pid), 'pause did not stop the renderer')
        ctl(d, 'resume')
        pid2, _, _ = round8['child'](d, owner, d.args.drop, '--status-fd')
        pids.append(pid2)
        require(status(d)['running'] and pid2 != pid and launcher.read_bytes() == saved, 'resume did not replay saved intent')
        quiet(profile, 'on\n')
        until('Quiet is visible', lambda: status(d)['quiet'] == 'on')
        for args in [('resume',), ('scene', 'Silent Decks'), ('next',)]:
            ctl(d, *args, error='QuietOn')
        require(not F['live'](pid2) and not status(d)['running'], 'Quiet did not stop playback')
        quiet(profile, 'invalid\n')
        until('Quiet is unavailable', lambda: status(d)['quiet'] == 'unavailable')
        for args in [('resume',), ('scene', 'Silent Decks'), ('next',)]:
            ctl(d, *args, error='QuietUnavailable')
        quiet(profile, 'off\n')
        until('Quiet has recovered without replay', lambda: status(d)['quiet'] == 'off')
        require(not status(d)['running'], 'Quiet recovery restarted wallpaper')
        # Simulate a newer saved revision written by another profile owner.
        # RunePaper has only loaded the old silent draft at this point.
        staged = launcher.with_suffix('.new')
        updated = saved.decode().replace('revision = 2', 'revision = 3').replace('audio = "off"', 'audio = "microphone"')
        require('audio = "microphone"' in updated, updated)
        staged.write_text(updated)
        staged.chmod(0o600)
        staged.replace(launcher)
        ctl(d, 'resume', error='MicrophoneConsentRequired')
        require(not status(d)['running'] and not drop['child_of'](owner.pid, d.args.drop, '--status-fd'),
                'a denied resume started a renderer')
        round8['quit_app'](d, owner, 'quit-round9-ctl', pid, pid2)
        require(not socket_path.exists(), 'control socket survived clean Quit')
    with d.process('round9-abrupt-exit', *round8['launch_args'](d, profile), '--tray-only', extra=extra, service=False) as owner:
        pids.append(owner.pid)
        ready(d)
        owner.kill()
        require(owner.wait(timeout=8) == -signal.SIGKILL and socket_path.is_socket(), 'expected an abandoned socket after SIGKILL')
    with d.process('round9-sigterm', *round8['launch_args'](d, profile), '--tray-only', extra=extra, service=False) as owner:
        pids.append(owner.pid)
        ready(d)
        owner.terminate()
        require(owner.wait(timeout=8) == 0 and not socket_path.exists(), 'SIGTERM did not clean up the socket')
    receipt(d, 'PASS: live IPC, playback, Quiet recovery and microphone refusals', pids=pids)
    return pids


def test_named_drop_resume(d, extra, microphone):
    key, peer = F['PEER'], F['TARGET']
    tag = 'drop-resume-mic' if microphone else 'drop-resume-silent'
    profile = d.root / tag
    profile.mkdir(mode=0o700)
    saved = profile / 'launcher.toml'
    audio = 'microphone' if microphone else 'off'
    saved.write_text('version = 3\nrevision = 1\n[last_confirmed]\nmode = "independent"\n'
                     f'[last_confirmed.assignments.{peer}.engine]\nkind = "pipes"\n'
                     'theme = "jade"\njoints = "mixed"\n'
                     f'[last_confirmed.assignments.{key}.engine]\nkind = "drop"\n'
                     f'[last_confirmed.assignments.{key}.engine.settings]\naudio = "{audio}"\n'
                     f'[last_confirmed.assignments.{key}.engine.settings.preset]\nkind = "mashup"\nseed = "3"\n')
    saved.chmod(0o600)
    before = saved.read_bytes()

    def recorders():
        return sorted(row['info']['props']['object.serial'] for row in json.loads(d.run('pw-dump', 'Node'))
                      if row['info']['props'].get('media.class') == 'Stream/Input/Audio')

    with d.process(tag, *round8['launch_args'](d, profile), extra=extra, service=False) as owner:
        drop['settings_window'](d, owner)
        ready(d)
        if microphone:
            push(d, tag + '-gui-resume', 'Resume wallpaper')

            def confirm_button():
                for line in F['read_ui'](d, tag + '-consent', enlarge=True):
                    words = [w['text'].strip().casefold() for w in line]
                    if words[:2] == ['cancel', 'confirm'] and words[-1:] == ['apply']:
                        first, last = line[1], line[-1]
                        return ((int(first['left']) + int(last['left']) + int(last['width'])) // 2,
                                int(first['top']) + int(first['height']) // 2)

            point = until('PaperDrop microphone confirmation button', confirm_button)
            require(not recorders(), 'capture opened before GUI confirmation')
            F['click'](d, *point)
        else:
            ctl(d, '--monitor', peer, 'resume')
            ctl(d, '--monitor', key, 'resume')
        original, _, argv = round8['child'](d, owner, d.args.drop, '--status-fd')
        other, _, _ = round8['child'](d, owner, d.args.pipes, '--status-fd')
        require(argv[argv.index('--mashup-seed') + 1] == '3', argv)
        if microphone:
            require(argv[argv.index('--audio-source') + 1] == 'mic', argv)
        else:
            require('--audio' not in argv, argv)
        streams = until('PaperDrop recording from the private microphone', recorders) if microphone else []
        require(len(streams) == int(microphone), streams)

        def playback_confirmed():
            info = status(d)
            return info['ready'] and all(info['monitors'][name]['running'] for name in (key, peer))

        until('both monitor starts confirmed before IPC Resume', playback_confirmed)
        ctl(d, '--monitor', key, 'resume')  # A confirmed, non-transient stream is a no-op.
        ctl(d, '--monitor', key, 'remash', '42')
        require(round8['child'](d, owner, d.args.drop, '--status-fd')[0] == original
                and saved.read_bytes() == before, 'Remash replaced the child or wrote the profile')
        ctl(d, '--monitor', key, 'resume', error='MicrophoneConsentRequired' if microphone else None)
        restored, _, restored_argv = round8['child'](d, owner, d.args.drop, '--status-fd')
        require(native_launch_args(restored_argv) == native_launch_args(argv) and saved.read_bytes() == before,
                'Resume rewrote the confirmed launch intent')
        if microphone:
            require(restored == original and recorders() == streams, 'IPC replaced microphone capture')
        else:
            require(restored != original and not F['live'](original), 'IPC did not retire the transient renderer')
        info = status(d)['monitors']
        require(info[key]['running'] and info[key]['preset'] == 'Mashup 3' and info[peer]['running']
                and round8['child'](d, owner, d.args.pipes, '--status-fd')[0] == other, 'Resume altered the peer slot')
        quiet(profile, 'invalid\n')
        until('Quiet is unavailable', lambda: status(d)['quiet'] == 'unavailable')
        ctl(d, '--monitor', key, 'resume', error='QuietUnavailable')
        require(not F['live'](restored) and not F['live'](other) and saved.read_bytes() == before,
                'Quiet allowed a restart or changed the profile')
        round8['quit_app'](d, owner, tag + '-quit', restored, other)
        receipt(d, 'PASS: named IPC Resume after PaperDrop Remash', microphone=microphone, original=original,
                restored=restored, peer=other, capture_serials=streams, saved_sha256=hashlib.sha256(before).hexdigest())
    return [owner.pid, original, restored, other]


def preview(d, shader, id_, extra, beat):
    helper = d.args.package / 'libexec/validate-glsl'
    suffix = 'beat' if beat else 'silent'
    log = d.logs / f'{id_}-preview-{suffix}.log'
    flags = ['--preview-test-beat', frames['BEAT']] if beat else []
    read = frames['read_exactly']
    w, h = frames['LIVE']
    header = f'papertoy-live/2 {w} {h} rgba8 meter8\n'.encode()
    with log.open('wb') as err, subprocess.Popen(
        [helper, '--preview-live-glsl', '--bundle', '--preview-meter', *flags], env={**d.env, **extra},
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, bufsize=0,
    ) as process:
        try:
            process.stdin.write(shader)
            process.stdin.close()
            require(read(process.stdout, len(header)) == header, f'{id_}: live preview protocol')
            result = [read(process.stdout, 8 + w * h * 4) for _ in range(4)]
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    meter = result[-1][:8]
    require(meter[7] == 255 and max(meter[:7]) > 0 if beat else meter == bytes(8), meter.hex())
    require(result[0][8:] != result[-1][8:], f'{id_}: no changing live frames')
    rgb = frames['rgb_bytes'](result[-1][8:])
    require(len(set(rgb)) > 20, f'{id_}: flat preview')
    (d.logs / f'{id_}-preview-{suffix}.ppm').write_bytes(f'P6\n{w} {h}\n255\n'.encode() + rgb)
    return rgb


def test_graphs(d, extra):
    profile = d.root / 'feedback-profile'
    library = d.root / 'feedback-library'
    profile.mkdir(mode=0o700)
    library.mkdir(mode=0o700)
    args = [*round8['launch_args'](d, profile), '--shader-dir', library, '--ffmpeg', d.args.ffmpeg]
    pids = []
    with d.process('round9-feedback', *args, extra=extra, service=False) as owner:
        pids.append(owner.pid)
        drop['settings_window'](d, owner)
        ready(d)
        for i, (id_, title) in enumerate(GRAPH):
            if i:
                push(d, f'{id_}-wallpaper-tab', 'Wallpaper')
            push(d, f'{id_}-community', 'Community')
            F['window'](d, owner.pid)
            until('Community search rendered', lambda: any(
                any(w['text'].casefold().startswith('search') for w in line)
                for line in F['read_ui'](d, f'{id_}-search-ready', enlarge=True)))
            package['ctrl_key'](d, 'f')
            package['ctrl_key'](d, 'a')
            d.run('wtype', '-s', '200', '-d', '35', title, '-s', '100')
            push(d, f'{id_}-select', title)
            package['ctrl_key'](d, 'Return')
            path = library / f'{id_}.ptbundle'
            until(f'{title} published and running', lambda: path.is_file() and status(d)['monitors'][F['PEER']]['shader'] == str(path), timeout=35)
            info = status(d)['monitors'][F['PEER']]
            require(info['running'] and info['engine'] == 'papertoy', info)
            pid, exe, wallpaper_args = round8['child'](d, owner, d.args.renderer, '--bundle')
            pids.append(pid)
            require('--bundle' in wallpaper_args and '--no-audio' in wallpaper_args, wallpaper_args)
            drop['animated'](d, f'{id_}-wallpaper')
            bundle = path.read_bytes()
            (d.logs / path.name).write_bytes(bundle)
            require(bundle[:8] == b'PTBND001' and [p['id'] for p in json.loads(bundle[12:])['buffers']] == ['A', 'B'], id_)
            helper = d.args.package / 'libexec/validate-glsl'
            validated = subprocess.run([helper, '--validate-glsl', '--bundle'], input=bundle, env={**d.env, **extra},
                                       capture_output=True, timeout=30)
            (d.logs / f'{id_}-validation.log').write_bytes(validated.stdout + validated.stderr)
            require(validated.returncode == 0, validated.stderr)
            silent = preview(d, bundle, id_, extra, False)
            beat = preview(d, bundle, id_, extra, True)
            require(frames['difference'](silent, beat) > 0.05, 'test beat did not change the preview')
            push(d, f'{id_}-studio', 'Experimental')
            package['scroll_details'](d, -30)
            if not i:
                push(d, 'show-video-options', 'Show export options')
                round8['by_label'](d, 'silent-duration-field', '10')
                package['ctrl_key'](d, 'a')
                d.run('wtype', '-s', '100', '1', '-s', '100')
            package['scroll_details'](d, 30)
            rect = F['window'](d, owner.pid)['rect']
            # Crop the Studio controls so OCR separates the short button label
            # from the output path and the explanatory text above it.
            push(d, f'{id_}-export', 'Export MP4', crop=(rect['x'] + 20, rect['y'] + 72, 160, 237))
            movie = profile / f'exports/{id_}-1920x1080.mp4'
            until(f'{title} produced an MP4', movie.is_file, timeout=100)
            info = json.loads(d.run(d.args.ffprobe, '-v', 'error', '-show_streams', '-of', 'json', movie))
            streams = info['streams']
            require(len(streams) == 1 and streams[0]['codec_type'] == 'video' and streams[0]['codec_name'] == 'h264' and
                    (streams[0]['width'], streams[0]['height']) == (1920, 1080) and int(streams[0]['nb_frames']) == 30, info)
            d.run(d.args.ffmpeg, '-v', 'error', '-threads', '2', '-i', movie, '-f', 'null', '-')
            shutil.copyfile(movie, d.logs / movie.name)
            (d.logs / f'{id_}-ffprobe.json').write_text(json.dumps(info, indent=2))
            receipt(d, 'PASS: feedback compile, live preview, wallpaper and Studio MP4', shader=id_,
                    sha256=hashlib.sha256(bundle).hexdigest(), renderer=str(exe), pid=pid)
        round8['quit_app'](d, owner, 'quit-round9-feedback', *pids[1:])
    return pids


def test_paperx(d, stack, extra):
    profile = d.root / 'paperx-profile'
    profile.mkdir(mode=0o700)
    saved = profile / 'launcher.toml'
    app, other = 'Round9 PaperX player', 'PaperX Other'
    saved.write_text('version = 2\nrevision = 1\n[last_confirmed]\n'
                     f'selected_output = "{F["PEER"]}"\n'
                     '[last_confirmed.engine]\nkind = "paperx"\n[last_confirmed.engine.settings]\n'
                     'hack = "lcdscrub"\nfps = 24\nrender_scale = 0.5\n'
                     f'audio_mode = "system-playback"\naudio_app = "{app}"\n'
                     'beat_glow = 0.25\nvignette = 0.15\n')
    saved.chmod(0o600)
    scenes = profile / 'scenes.toml'
    scenes.write_text('[[scenes]]\nname = "PaperX Mic"\n[scenes.wallpaper]\npolicy = "legacy-named"\n'
                      f'[scenes.wallpaper.snapshot]\nselected_output = "{F["PEER"]}"\n'
                      '[scenes.wallpaper.snapshot.engine]\nkind = "paperx"\n'
                      '[scenes.wallpaper.snapshot.engine.settings]\nhack = "glmatrix"\naudio_mode = "microphone"\n')
    scenes.chmod(0o600)
    tone = d.root / 'paperx-audio.wav'
    with wave.open(str(tone), 'wb') as wav:
        wav.setparams((2, 2, 48000, 0, 'NONE', 'not compressed'))
        wav.writeframes(b'\0' * (48000 * 4 * 120))
    overrides = round8['overrides']
    args = round8['launch_args'](d, profile)
    with d.process('round9-paperx', *args, extra={**extra, **overrides, 'RUNEPAPER_PAPERX': str(d.args.paperx)}, service=False) as owner:
        drop['settings_window'](d, owner)
        initial = ready(d)
        require(initial['monitors'][F['PEER']]['engine'] == 'paperx' and not initial['running'], initial)
        with A['watch'](d, 'round9-paperx-mic-refusal', silent=True):
            ctl(d, 'scene', 'PaperX Mic', error='MicrophoneConsentRequired')
            require(not drop['child_of'](owner.pid, d.args.paperx, '--status-fd'), 'IPC started PaperX microphone')
        players = [stack.enter_context(d.process(f'paperx-player-{i}', 'pw-play', '-P',
                      f'{{ application.name = "{name}" }}', tone)) for i, name in enumerate((app, other))]
        until('both PaperX player streams', lambda: all(name in d.run('pw-dump', 'Node').decode() for name in (app, other)))
        def shows(tag, word):
            return any(word in ' '.join(w['text'].casefold() for w in line)
                       for line in F['read_ui'](d, tag, enlarge=True))
        until('PaperX catalog visible', lambda: shows('paperx-catalog-before', 'search hacks') and
              shows('paperx-unfiltered', 'abstractile'), timeout=30)
        package['ctrl_key'](d, 'f')
        d.run('wtype', '-s', '200', '-d', '35', 'glmatrix opengl', '-s', '100')
        until('PaperX filtered to the expected hack', lambda: shows('paperx-search-text', 'glmatrix opengl') and
              shows('paperx-filtered', 'gl matrix') and
              not shows('paperx-filtered-excludes', 'abstractile'), timeout=25)
        receipt(d, 'PaperX search matched hack ID and category and excluded unrelated entries')
        push(d, 'paperx-apply', 'Apply wallpaper')
        pid, exe, argv = round8['child'](d, owner, d.args.paperx, '--status-fd')
        require('--audio' in argv and '--live-control' in argv and '--beat-clock' not in argv
                and '--test-beat' not in argv and '--beat-pulse' not in argv
                and argv[argv.index('--audio-app') + 1] == app, argv)
        env = Path('/proc', str(pid), 'environ').read_bytes().split(b'\0')
        require(not any(item.partition(b'=')[0].decode('ascii', 'replace') in overrides for item in env),
                'PaperX inherited PipeWire targeting overrides')
        require(b'PIPEWIRE_NODE=invalid-round8' in Path('/proc', str(owner.pid), 'environ').read_bytes().split(b'\0'),
                'missing adversarial environment in fixture')
        graph = until('PaperX captures only the selected app', lambda: round8['capture_graph'](d, pid, app), timeout=20)
        (d.logs / 'paperx-audio-graph.json').write_text(json.dumps(graph, indent=2))
        rev = lambda: tomllib.loads(saved.read_text())['revision']
        until('PaperX initial save', lambda: rev() == 2, timeout=20)
        def producer():
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                return {Path('/proc', str(p), 'exe').resolve(strict=True).name: p
                        for p in package['direct'](pid)}

        kids = until('PaperX Xvfb and lcdscrub running', lambda: pids if
                     (pids := producer()) and {'Xvfb', 'lcdscrub'} <= pids.keys() else None)

        def sample(label):
            hashes, corners = set(), []
            for i in range(20):
                ppm = d.run('grim', '-o', F['PEER'], '-t', 'ppm', '-')
                header, rgb = ppm.split(b'\n255\n', 1)
                width, height = map(int, header.split()[1:])
                require(len(rgb) == width * height * 3, 'unexpected PaperX frame geometry')
                hashes.add(hashlib.sha256(rgb).hexdigest())
                # LCD Scrub draws bright test patterns. Pool all four corners
                # to avoid comparing a dark bar in one frame to a white bar in another.
                w, h = width // 10, height // 10
                rows = [rgb[y * width * 3:(y + 1) * width * 3]
                        for y in (*range(h), *range(height - h, height))]
                corners.append(max(max(row[:w * 3] + row[-w * 3:]) for row in rows))
                if i == 0:
                    (d.logs / f'paperx-{label}.ppm').write_bytes(ppm)
                time.sleep(.06)
            return {'corner_peak': max(corners), 'frame_hashes': sorted(hashes)}

        before = until('bright PaperX wallpaper before FX', lambda: result if
                       (result := sample('before-fx'))['corner_peak'] > 175 else None, timeout=22)
        round8['by_label'](d, 'paperx-vignette-slider', 'Vignette', sidebar=False, field=True)
        d.run('wtype', '-s', '150', '-k', 'End', '-s', '150')
        push(d, 'paperx-apply-live-fx', 'Apply wallpaper')
        until('PaperX FX acknowledged and saved', lambda: rev() == 3, timeout=20)
        actual = tomllib.loads(saved.read_text())['last_confirmed']['engine']['settings']
        require(actual.get('vignette') == 1.0 and actual['beat_glow'] == 0.25
                and actual['audio_app'] == app, actual)
        after = sample('after-fx')
        receipt(d, 'PaperX compositor frames before and after FX', before=before, after=after)
        require(after['corner_peak'] < before['corner_peak'] * .85,
                'maximum vignette did not dim rendered wallpaper corners')
        require(round8['child'](d, owner, d.args.paperx, '--status-fd')[0] == pid
                and kids == producer(), 'FX update replaced the PaperX supervisor, Xvfb, or hack')
        require(round8['capture_graph'](d, pid, app), 'FX update interrupted the selected app capture')
        round8['by_label'](d, 'paperx-discover-apps', 'Discover live apps', sidebar=False)
        round8['by_label'](d, 'paperx-choose-other', f'Use {other}', sidebar=False)
        require(rev() == 3 and round8['capture_graph'](d, pid, app), 'picker changed capture before Apply')
        push(d, 'paperx-apply-new-app', 'Apply wallpaper')
        until('PaperX app change saved', lambda: rev() == 4, timeout=20)
        replacement, _, replacement_argv = round8['child'](d, owner, d.args.paperx, '--status-fd')
        require(replacement != pid and not F['live'](pid) and not any(F['live'](kid) for kid in kids.values())
                and replacement_argv[replacement_argv.index('--audio-app') + 1] == other,
                'PaperX did not replace the original capture on app change')
        replacement_kids = package['direct'](replacement)
        switched = until('PaperX captures the newly selected app',
                         lambda: round8['capture_graph'](d, replacement, other), timeout=20)
        (d.logs / 'paperx-new-app-graph.json').write_text(json.dumps(switched, indent=2))
        ctl(d, 'pause')
        require(not F['live'](replacement) and not any(F['live'](kid) for kid in replacement_kids),
                'Pause left PaperX children alive')
        ctl(d, 'scene', 'PaperX Mic', error='MicrophoneConsentRequired')
        require(not status(d)['running'] and rev() == 4, 'IPC changed playback after microphone refusal')
        round8['quit_app'](d, owner, 'quit-round9-paperx', replacement, *replacement_kids)
        receipt(d, 'PASS: PaperX search, app-only capture, in-place FX and microphone refusal',
                pid=pid, executable=str(exe), argv=argv, children=kids, settings=actual,
                replacement=replacement, replacement_argv=replacement_argv, replacement_children=sorted(replacement_kids))
    return [owner.pid, pid, *kids.values(), replacement, *replacement_kids, *(p.pid for p in players)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'drop', 'pipes', 'paperx', 'renderer', 'egl-vendor', 'vulkan-icd'):
        parser.add_argument('--' + key, type=lambda value: Path(value).resolve(strict=True),
                            required=key in ('package', 'drop', 'pipes', 'renderer'))
    parser.add_argument('--evidence', required=True, type=Path)
    parser.add_argument('--only', choices=('control', 'graphs', 'paperx'))
    args = parser.parse_args()
    require(args.only in ('control', 'graphs') or args.paperx, 'full Round 9 verification requires --paperx')
    args.with_tray = False
    args.ffmpeg, args.ffprobe = (shutil.which(tool) for tool in ('ffmpeg', 'ffprobe'))
    require(args.ffmpeg and args.ffprobe, 'ffmpeg and ffprobe are needed for the graph suite')
    args.evidence = args.evidence.resolve()
    args.evidence.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-round9-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        d = Desktop(Path(root), args.evidence, args)
        F['start'](d, stack)
        d.env['LP_NUM_THREADS'] = '2'
        source_config = d.config / 'pipewire/pipewire.conf.d'
        source_config.mkdir(parents=True)
        (source_config / '10-test-source.conf').write_text(
            'context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }\n')
        A['private_audio'](d, stack)
        extra = F['renderer_env'](d)
        if args.vulkan_icd:
            extra['VK_DRIVER_FILES'] = str(args.vulkan_icd)
        pids = []
        if args.only in (None, 'control'):
            with A['watch'](d, 'round9-control-audio-privacy', silent=True):
                pids += test_control(d, extra)
                pids += test_named_drop_resume(d, extra, False)
            pids += test_named_drop_resume(d, extra, True)
        if args.only in (None, 'graphs'):
            with A['watch'](d, 'round9-feedback-audio-privacy', silent=True):
                pids += test_graphs(d, extra)
        if args.only in (None, 'paperx'):
            pids += test_paperx(d, stack, extra)
        pids += [p.pid for p in d.children.values()]
    F['SHARED']['checkpoint']()
    require(not Path(root).exists() and not any(F['live'](pid) for pid in pids), 'fixture teardown incomplete')
    receipt(d, 'PASS: packaged Round 9 and clean teardown', only=args.only, pids=pids)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
