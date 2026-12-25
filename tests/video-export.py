#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Drive the packaged Experimental video studio on private headless Sway."""
import argparse
import contextlib
import ctypes
import json
import math
import os
from pathlib import Path
import runpy
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import tomllib
import wave

P = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F = P['F']
until, require, receipt, live, push = (F[k] for k in ('until', 'require', 'receipt', 'live', 'push'))


def tone(path, seconds=1):
    with wave.open(str(path), 'wb') as wav:
        wav.setparams((1, 2, 48000, 0, 'NONE', 'not compressed'))
        wav.writeframes(b''.join(struct.pack('<h', int(12000 * math.sin(2 * math.pi * 440 * i / 48000)))
                                 for i in range(48000 * seconds)))


def seed_scene(profile, library):
    scene_source = library / 'DeletedScene.glsl'
    scene_source.write_text('void mainImage(out vec4 c, in vec2 p) { c = vec4(.02, .88, .08, 1.); }\n')
    profile.mkdir(mode=0o700, parents=True)
    assignments = []
    for output, path in [(F['TARGET'], library / 'Magenta.glsl'), (F['PEER'], scene_source)]:
        engine = f'scenes.wallpaper.snapshot.assignments."{output}".engine'
        assignments.append(f'''[{engine}]
kind = "paper-toy"
brightness = 100
[{engine}.content]
kind = "glsl"
shader_path = {json.dumps(str(path))}
shader_source = {json.dumps(path.read_text())}
[{engine}.audio]
mode = "off"
recipe = "shader-only"
[{engine}.audio.controls]
time_reactive = false
time_strength_percent = 135
visual_reactive = false
visual_strength_percent = 100
recipe_strength_percent = 70
''')
    (profile / 'scenes.toml').write_text('''[[scenes]]
name = "Archived Shader"
[scenes.wallpaper]
policy = "independent"
[scenes.wallpaper.snapshot.overrides]
''' + ''.join(assignments))
    return scene_source


def export_scene_and_community(d, app, wallpaper, wallpapers, launcher, saved, scene_source,
                               ffmpeg, ffprobe, trace, encoder_trace):
    scroll = P['scroll_details']
    click = P['click_scene_widget']
    live_pixels = F['frame'](d, F['PEER'])[2]

    def edit(label, text, value):
        def locate():
            for line in F['read_ui'](d, label, enlarge=True):
                for word in line:
                    if text in word['text'].casefold():
                        return int(word['left']) + int(word['width']) // 2, int(word['top']) + int(word['height']) // 2
        F['click'](d, *until(f'visible file field for {label}', locate))
        P['ctrl_key'](d, 'a')
        d.run('wtype', '-s', '100', '-d', '20', value, '-s', '120')

    def dropdown(label, caption, option):
        # The closed recipe/style fields have the same value. Anchor each
        # click to its own caption and allow wheel motion to settle first.
        def locate():
            for line in F['read_ui'](d, label, enlarge=True):
                for i, word in enumerate(line):
                    if ' '.join(item['text'] for item in line[i:]).casefold().startswith(caption):
                        return int(word['left']) + 105, int(word['top']) + 35
        time.sleep(.4)
        F['click'](d, *until(f'caption above {label}', locate))
        push(d, label + '-pick', option)

    def unchanged():
        require(wallpapers(app) == [wallpaper] and live(wallpaper) and launcher.read_bytes() == saved,
                'export interrupted wallpaper or changed its saved state')
        require(F['frame'](d, F['PEER'])[2] == live_pixels, 'offline export changed displayed wallpaper pixels')

    def inspect(movie, audio, length):
        info = json.loads(d.run(ffprobe, '-v', 'error', '-show_streams', '-show_format', '-of', 'json', movie))
        (d.logs / f'{movie.stem}-ffprobe.json').write_text(json.dumps(info, indent=2) + '\n')
        require([item['codec_name'] for item in info['streams']] == ['h264'] + (['aac'] if audio else [])
                and int(info['streams'][0]['nb_frames']) == 30 * length
                and abs(float(info['format']['duration']) - length) < .05
                and (not audio or abs(float(info['streams'][1]['duration']) - length) < .05),
                'unexpected render or mux length')

    scene_source.unlink()
    live_profile = tomllib.loads(saved.decode())['last_confirmed']
    audio_mode = (live_profile.get('audio', 'off') if 'engine' not in live_profile
                  else live_profile['engine']['audio']['mode'])
    require(not scene_source.exists() and audio_mode == 'off',
            'the source must be gone and the live profile must use the silent audio recipe')
    unchanged()
    wav = d.root / 'long-tone.wav'
    tone(wav, seconds=3)
    scroll(d, -45)
    push(d, 'studio-pick-saved-scene-target', 'Saved Scene')
    push(d, 'studio-open-saved-scene-picker', 'Choose a saved scene')
    push(d, 'studio-pick-archived-shader', 'Archived Shader')
    click(d, 'studio-open-monitor-picker', ['choose', 'a', 'monitor', 'assignment'])
    click(d, 'studio-pick-scene-monitor', [F['PEER'].casefold()])
    edit('studio-wav-field', 'synthetic', str(wav))
    click(d, 'studio-clip-length', ['blank', 'uses', 'full', 'wav'])
    d.run('wtype', '-s', '100', '-d', '50', '1', '-s', '100')
    scroll(d, 3)
    dropdown('studio-recipe-picker', 'wav beat recipe', 'Soft Glow')
    dropdown('studio-style-picker', 'wav visual style', 'Pulse')
    scroll(d, 5)
    # Keep the verification pixel away from any previous background or watermark.
    with P['A']['watch'](d, 'studio-saved-scene-capture', silent=True):
        trace.unlink(missing_ok=True)
        push(d, 'studio-export-archived-shader', 'Export MP4')
        movie = launcher.parent / 'exports/DeletedScene-1920x1080.mp4'
        until('published saved shader without its library file', movie.is_file, timeout=90)
    unchanged()
    inspect(movie, audio=True, length=1)
    renderer = json.loads(trace.read_text())
    encoder = json.loads(encoder_trace.read_text())
    strength = next((float(v) for k, v in zip(renderer, renderer[1:]) if k == '--audio-recipe-strength'), .70)
    require({('--audio-recipe', 'soft-glow'), ('--audio-visual-style', 'pulse'), ('--duration', '1')}
            <= set(zip(renderer, renderer[1:]))
            and ('-t', '1') in zip(encoder, encoder[1:])
            and strength > 0
            and not {'--beat-clock', '--status-fd', '--output'}.intersection(renderer),
            f'expected synced offline clip and explicit effects: {renderer}, {encoder}')
    frame = d.run(ffmpeg, '-v', 'error', '-threads', '2', '-i', movie, '-vf', 'crop=2:2:960:540',
                  '-frames:v', '1', '-pix_fmt', 'rgb24', '-c:v', 'rawvideo', '-threads:v', '1', '-f', 'rawvideo', '-')
    require(len(frame) == 12 and frame[1] > max(frame[0], frame[2]) + 65,
            f'decoded Scene did not use selected monitor shader: {list(frame)}')
    receipt(d, 'Saved Scene exported selected assignment without original or wallpaper changes',
            scene='Archived Shader', monitor=F['PEER'], wallpaper=wallpaper, sample=list(frame[:3]),
            recipe='Soft Glow', style='Pulse', wav_seconds=3, clip_seconds=1, renderer=renderer, encoder=encoder)

    scroll(d, -45)
    push(d, 'studio-pick-community-target', 'Community shader')
    rect = F['window'](d, app.pid)['rect']
    # The summary repeats the empty picker's label above the target buttons.
    push(d, 'studio-open-community-picker', 'Choose a Community shader',
         crop=(rect['x'] + 28, rect['y'] + 370, 450, 106))
    push(d, 'studio-pick-drift-field', 'Drift Field')
    scroll(d, 8)
    with P['A']['watch'](d, 'studio-community-capture', silent=True):
        push(d, 'studio-export-community', 'Export MP4')
        movie = launcher.parent / 'exports/DriftField-1920x1080.mp4'
        until('published Community shader without adding it to Local', movie.is_file, timeout=90)
    unchanged()
    inspect(movie, audio=True, length=1)
    require(not scene_source.with_name('DriftField.glsl').exists(), 'Community export created a Local shader')
    receipt(d, 'Community shader exported directly without changing Local or wallpaper', shader='Drift Field')


def verify(d, movie, ffmpeg, ffprobe, watermark, *, background=False):
    streams = json.loads(d.run(ffprobe, '-v', 'error', '-show_streams', '-show_format',
                               '-of', 'json', movie))
    video = streams['streams'][0]
    codecs = [stream['codec_name'] for stream in streams['streams']]
    expected_codecs, seconds = (['h264'], 10) if d.args.silent or d.args.source == 'paperx' else (['h264', 'aac'], 1)
    require(codecs == expected_codecs, f'wrong MP4 codecs: {codecs}')
    require((video['width'], video['height'], video['avg_frame_rate']) == (1920, 1080, '30/1'),
            'wrong resolution or frame rate')
    require(int(video['nb_frames']) == 30 * seconds
            and seconds - .02 <= float(streams['format']['duration']) <= seconds + .05,
            'WAV or silent duration did not control the exported duration')
    subprocess.run([ffmpeg, '-v', 'error', '-xerror', '-i', movie, '-f', 'null', '-'],
                   env=d.env, timeout=45, check=True)
    state = 'on' if watermark else 'off'
    prefix = 'background-' if background else ''
    shutil.copyfile(movie, d.logs / f'{prefix}watermark-{state}.mp4')
    (d.logs / f'{prefix}ffprobe-{state}.json').write_text(json.dumps(streams, indent=2) + '\n')
    receipt(d, 'MP4 decoded', watermark=watermark, codecs=codecs, frames=30 * seconds, duration=streams['format']['duration'],
            size=[video['width'], video['height']], background=background)


def verify_watermark_pixels(d, ffmpeg):
    # The GLSL fixture is a solid color, so changes in the icon cannot come
    # from an animated backdrop. Use decoded RGB pixels, not a file-size delta.
    movies = [d.logs / f'watermark-{state}.mp4' for state in ('off', 'on')]
    crop = 'crop=256:96:1656:984'
    area = 256 * 96 * 3

    def decode(movie, *args):
        return subprocess.run([ffmpeg, '-v', 'error', '-y', '-threads', '2', '-i', movie,
                               '-filter_threads', '2', *args], env=d.env,
                              check=True, capture_output=True, timeout=45).stdout

    def samples(movie):
        frames = decode(movie, '-vf', f"select='eq(n,0)+eq(n,24)',{crop}",
                        '-fps_mode', 'passthrough', '-frames:v', '2', '-pix_fmt', 'rgb24',
                        '-c:v', 'rawvideo', '-threads:v', '1', '-f', 'rawvideo', '-')
        require(len(frames) == area * 2, 'did not decode both watermark samples')
        return frames[:area], frames[area:]

    def delta(a, b, x, y):
        i = (y * 256 + x) * 3
        return max(abs(a[i+c] - b[i+c]) for c in range(3))

    off0, off24 = samples(movies[0])
    on0, on24 = samples(movies[1])
    flat = off0[:3] * (256 * 96)
    for off in (off0, off24):
        require(max(abs(a-b) for a, b in zip(off, flat)) <= 3,
                'unchecked export is not a uniform shader in the bottom-right corner')
    for on, off in ((on0, off0), (on24, off24)):
        require(sum(delta(on, off, x, y) >= 40 for y in range(96) for x in range(256)) > 6500,
                'checked export has no visible bottom-right glass pill')
        require(max(delta(on, off, x, y) for y in range(96) for x in range(16)) <= 8,
                'watermark changed decoded pixels far outside the pill')
        lettering = sum(on[(y * 256 + x) * 3 + 1] > 185 for y in range(25, 58) for x in range(97, 226))
        require(lettering > 275, f'checked export is missing bright RunePaper lettering: {lettering=}')
    icon = sum(delta(on0, on24, x, y) > 18 for y in range(18, 66) for x in range(40, 90))
    text = sum(delta(on0, on24, x, y) > 18 for y in range(25, 57) for x in range(97, 226))
    require(icon > 180 and text < 25, f'emblem must animate without moving the text: {icon=}, {text=}')

    decode(movies[1], '-frames:v', '1', '-threads:v', '1', d.logs / 'watermark-1080p-0.00s.png')
    decode(movies[1], '-filter_complex_threads', '1', '-filter_complex',
           f"{crop},split[a][b];[a]trim=end_frame=1,setpts=PTS-STARTPTS[a0];"
           '[b]trim=start_frame=24:end_frame=25,setpts=PTS-STARTPTS[b24];'
           '[a0][b24]hstack,scale=iw*2:ih*2:flags=neighbor',
           '-frames:v', '1', '-threads:v', '1', d.logs / 'watermark-detail-0.00s-0.80s.png')
    receipt(d, 'Watermark pixel checks passed', changed_icon_pixels=icon, changed_text_pixels=text)


def verify_background_pixels(d, movie, ffmpeg, watermark):
    frame = subprocess.run([ffmpeg, '-v', 'error', '-threads', '2', '-i', movie,
                            '-frames:v', '1', '-pix_fmt', 'rgb24', '-c:v', 'rawvideo',
                            '-threads:v', '1', '-f', 'rawvideo', '-'],
                           env=d.env, check=True, capture_output=True, timeout=45).stdout
    require(len(frame) == 1920 * 1080 * 3, 'missing decoded background test frame')

    def rgb(x, y):
        i = (y * 1920 + x) * 3
        return tuple(frame[i:i+3])

    def close(pixel, expected):
        return max(abs(a-b) for a, b in zip(pixel, expected)) <= 9

    bg, shader = (24, 174, 83), (255, 26, 64)
    half = tuple(round((fg + back) / 2) for fg, back in zip(shader, bg))
    samples = [rgb(200, 400), rgb(960, 400), rgb(1800, 400), rgb(1325, 1060)]
    require(all(close(actual, expected) for actual, expected in zip(samples, (shader, half, bg, bg))),
            f'opaque, premultiplied, and transparent regions did not decode correctly: {samples}')
    bright = sum(rgb(x, y)[1] > 202 for x in range(1753, 1882) for y in range(1009, 1042))
    dark = sum(rgb(x, y)[1] < 125 for x in range(1720, 1880) for y in range(1004, 1052))
    require(bright > 250 and dark > 3500 if watermark else bright == dark == 0,
            f'wrong watermark over the transparent region: {watermark=}, {bright=}, {dark=}')
    receipt(d, 'Background and shader pixel checks passed', watermark=watermark,
            samples=samples, bright_watermark_pixels=bright, dark_watermark_pixels=dark)


def verify_paperx_pixels(d, movie, ffmpeg, watermark):
    state = 'on' if watermark else 'off'
    visible_wordmark = False
    for second in ('0', '1'):
        image = d.logs / f'paperx-badge-{state}-{second}.png'
        d.run(ffmpeg, '-v', 'error', '-ss', second, '-threads', '2', '-i', movie,
              '-vf', 'crop=140:38:1750:1005,scale=840:228,format=gray', '-filter_threads', '2',
              '-frames:v', '1', '-threads:v', '1', image)
        text = d.run('tesseract', image, 'stdout', '-l', 'eng', '--psm', '7').decode()
        (d.logs / f'paperx-badge-{state}-{second}.txt').write_text(text)
        visible_wordmark |= 'runepaper' in ''.join(c.lower() for c in text if c.isalpha())
    require(visible_wordmark == watermark, f'wrong RunePaper wordmark visibility: {watermark=}')
    receipt(d, 'PaperX wordmark pixels verified', watermark=watermark)


def exercise(d, stack, ffmpeg, ffprobe):
    a = d.args
    wrapper = a.package / 'bin/papertoy-desktop'
    line, = [line for line in wrapper.read_text().splitlines() if line.startswith('exec ')]
    words = shlex.split(line)
    renderer = Path(words[words.index('--renderer') + 1])
    require(renderer.is_file(), 'package wrapper does not name a renderer')
    app_bin = Path(words[1])
    extra = F['renderer_env'](d)
    if a.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(a.vulkan_icd)
    d.env['LP_NUM_THREADS'] = '2'
    F['start'](d, stack)

    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    shader = library / 'Magenta.glsl'
    shader.write_text('void mainImage(out vec4 c, in vec2 p) { c = vec4(.53, .24, .55, 1.); }\n')
    if a.source == 'glsl':
        (library / 'Transparent.glsl').write_text(
            'void mainImage(out vec4 c, in vec2 p) { float x = p.x / iResolution.x; '
            'c = vec4(1., .10, .25, x < .33 ? 1. : x < .66 ? .5 : 0.); }\n')
    wav = d.root / 'synthetic tone.wav'
    tone(wav)
    launcher = d.config / 'papertoy/launcher.toml'
    round7 = a.source == 'glsl' and not a.silent
    scene_source = seed_scene(launcher.parent, library) if round7 else None
    private_bin = d.root / 'export-tools'
    private_bin.mkdir()
    stall_encoder = d.root / 'stall-encoder'
    encoder_pid = d.root / 'encoder-pid'
    encoder_pipe = d.root / 'encoder-pipe'
    renderer_pipe = d.root / 'renderer-pipe'
    encoder_trace = d.root / 'offline-encoder-argv.json'
    stallable = a.source == 'paperx' or (a.source == 'pipes' and not a.silent)
    if stallable:
        # Hold the pipe open without reading so the real renderer is stuck on
        # stdout. Other runs, including the finished MP4 below, exec ffmpeg.
        encoder = private_bin / 'ffmpeg'
        encoder.write_text(f'#!{sys.executable}\nimport os, pathlib, signal, sys\n'
                           f'pathlib.Path({str(encoder_pipe)!r}).write_text(os.readlink("/proc/self/fd/0"))\n'
                           f'if pathlib.Path({str(stall_encoder)!r}).exists():\n'
                           '    pathlib.Path(sys.argv[-1]).write_bytes(b"partial")\n'
                           f'    pathlib.Path({str(encoder_pid)!r}).write_text(str(os.getpid()))\n'
                           '    signal.pause()\n'
                           f'os.execv({str(ffmpeg)!r}, [{str(ffmpeg)!r}, *sys.argv[1:]])\n')
        encoder.chmod(0o700)
    elif round7:
        encoder = private_bin / 'ffmpeg'
        encoder.write_text(f'#!{sys.executable}\nimport json, os, pathlib, sys\n'
                           f'pathlib.Path({str(encoder_trace)!r}).write_text(json.dumps(sys.argv[1:]))\n'
                           f'os.execv({str(ffmpeg)!r}, [{str(ffmpeg)!r}, *sys.argv[1:]])\n')
        encoder.chmod(0o700)
    else:
        (private_bin / 'ffmpeg').symlink_to(ffmpeg)
    flags = []
    trace = d.root / 'offline-engine-argv.json'
    if a.source == 'paperx':
        extra['RUNEPAPER_PAPERX'] = str(a.paperx)
        paperx_exec = a.paperx.with_name('.paperx-wrapped').resolve(strict=True)
    elif a.source != 'glsl' or round7:
        bin_ = renderer if round7 else getattr(a, a.source)
        proxy = d.root / 'trace-native-engine'
        proxy.write_text(f'#!{sys.executable}\nimport os, pathlib, sys, json\n'
                         'args = sys.argv[1:]\n'
                         'if "--render-frames" in args:\n'
                         f'    pathlib.Path({str(trace)!r}).write_text(json.dumps(args))\n'
                         f'    pathlib.Path({str(renderer_pipe)!r}).write_text(os.readlink("/proc/self/fd/1"))\n'
                         f'os.execv({str(bin_)!r}, [{str(bin_)!r}, *args])\n')
        proxy.chmod(0o700)
        flags = [{'glsl': '--renderer', 'pipes': '--pipes-renderer', 'drop': '--drop-renderer'}[a.source], proxy]
    real_renderer = renderer.with_name('.papertoy-wrapped').resolve(strict=True)

    def wallpapers(app):
        children = []
        for pid in P['direct'](app.pid):
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                proc = Path(f'/proc/{pid}')
                if (proc.joinpath('exe').resolve(strict=True) == real_renderer
                        and b'--render-frames' not in proc.joinpath('cmdline').read_bytes().split(b'\x00')):
                    children.append(pid)
        return children

    def open_studio(name, *, first=False):
        app = stack.enter_context(d.process(name, wrapper, '--output', F['PEER'],
                                            *flags, extra={**extra, 'PATH': str(private_bin)}, service=False))
        n = F['window'](d, app.pid)
        require(Path(f'/proc/{app.pid}/exe').resolve() == app_bin, 'wrong companion')
        F['sway'](d, f'[con_id={n["id"]}]', 'resize', 'set', '1150', '740')
        F['sway'](d, f'[con_id={n["id"]}]', 'move', 'position', 'center')
        receipt(d, 'packaged studio', launch=name, pid=app.pid, wrapper=str(wrapper), companion=str(app_bin),
                renderer=str(renderer), ffmpeg=str(ffmpeg), ffprobe=str(ffprobe))
        if first:
            rect = F['window'](d, app.pid)['rect']
            push(d, f'{name}-select-local-shader', 'Magenta', crop=(rect['x'] + 16, rect['y'] + 110, 285, 440))
        # Opening Settings never starts playback, including on restart.
        previous = launcher.read_bytes() if launcher.is_file() else None
        push(d, f'{name}-apply-wallpaper', 'Apply wallpaper')

        def saved_profile():
            with contextlib.suppress(FileNotFoundError):
                profile = launcher.read_bytes()
                # Apply commits a new revision even when restarting the same wallpaper.
                if profile != previous:
                    return profile

        saved = until('new saved wallpaper revision', saved_profile)
        wallpaper, = until('packaged wallpaper running', lambda: wallpapers(app))
        return app, wallpaper, saved

    def open_export_options(name):
        if a.source == 'pipes':
            push(d, f'{name}-open-pipes-draft', '3D Pipes')
            if a.published_pipes_style:
                P['scroll_details'](d, 9, sidebar=True)
                push(d, f'{name}-set-orbit-camera', 'Orbit')
                pipes_ui = runpy.run_path(str(Path(__file__).with_name('pipes-package.py')))
                pipes_ui['edit_published_style'](d, name)
                P['scroll_details'](d, -25, sidebar=True)
            else:
                push(d, f'{name}-set-teapot-joints', 'Teapot')
        elif a.source == 'drop':
            push(d, f'{name}-open-milkdrop-draft', 'MilkDrop')
            push(d, f'{name}-open-deck-a-starters', 'Pick Starter')
            push(d, f'{name}-select-aurora', 'Aurora Warp')
        elif a.source == 'paperx':
            P['click_scene_widget'](d, f'{name}-open-paperx-draft', ['xscreensaver', 'paperx'])
            push(d, f'{name}-select-hack', 'Abstractile')
        push(d, f'{name}-open-experimental', 'Experimental')
        push(d, f'{name}-open-export-options', 'Show export options')
        if a.source != 'glsl':
            push(d, f'{name}-pick-export-engine', {'pipes': '3D Pipes', 'drop': 'MilkDrop', 'paperx': 'XScreenSaver'}[a.source])
        if a.source == 'paperx':
            S = P['S']
            S['status'](d, f'{name}-paperx-silent-note', 'always exports silent video')
            ui = '\n'.join(' '.join(w['text'] for w in line) for line in F['read_ui'](d, f'{name}-paperx-controls'))
            require('Leave blank for a silent video' not in ui and 'Background image (optional)' not in ui,
                    'PaperX exposed GLSL-only background or WAV controls')
        elif not a.silent:
            push(d, f'{name}-focus-wav-input', 'Leave blank for a silent video')
            d.run('wtype', '-s', '100', '-d', '20', str(wav), '-s', '100')
        if a.silent or a.source in ('glsl', 'paperx'):
            # Duration or the GLSL background controls can put Export below the viewport.
            P['scroll_details'](d, 7)

    stem = {'glsl': 'Magenta', 'pipes': '3d-pipes', 'drop': 'milkdrop', 'paperx': 'xscreensaver'}[a.source]
    output = launcher.parent / f'exports/{stem}-1920x1080.mp4'

    def no_temp_files():
        scratch = Path(d.env['TMPDIR'])
        return (sorted(output.parent.iterdir()) == [output]
                and not list(scratch.glob('runepaper-video-shader-*'))
                and (a.source != 'paperx' or not list(scratch.glob('paperx-*'))))

    def check_teardown(app, wallpaper, watermark):
        state = 'on' if watermark else 'off'
        movie = output.read_bytes()
        stall_encoder.touch()
        if a.source == 'paperx':
            def baseline_ready():
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    if P['descendants'](app.pid) == {wallpaper}:
                        return P['descendants'](os.getpid())
            baseline = until('preview children stopped before export', baseline_ready)

        def stalled(label):
            encoder_pid.unlink(missing_ok=True)
            push(d, f'{label}-watermark-{state}', 'Export MP4')

            def children():
                with contextlib.suppress(FileNotFoundError, ValueError):
                    pid = int(encoder_pid.read_text())
                    owned = P['direct'](app.pid)
                    for child in owned - {pid, wallpaper}:
                        with contextlib.suppress(FileNotFoundError):
                            cmd = Path(f'/proc/{child}/cmdline').read_bytes().split(b'\0')
                            if b'--render-frames' in cmd and pid in owned:
                                return pid, child

            pids = until('both offline children are stalled', children)
            encoder, renderer = pids
            descendants = set()
            if a.source == 'paperx':
                proc = Path('/proc', str(renderer))
                require((proc / 'exe').resolve(strict=True) == paperx_exec, 'not the expected packaged PaperX binary')
                argv = (proc / 'cmdline').read_bytes().decode().rstrip('\0').split('\0')[1:]
                require(argv == ['--render-frames', '1920x1080', '--fps', '30', '--raw-rgba',
                                 '--duration', '10', '--hack', 'abstractile'], f'wrong PaperX args: {argv}')

                def producers():
                    with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                        children = P['descendants'](renderer)
                        names = {(Path('/proc', str(pid)) / 'exe').resolve(strict=True).name for pid in children}
                        if {'Xvfb', 'abstractile'} <= names:
                            return children
                descendants = until('PaperX owns real Xvfb and hack producers', producers)
                receipt(d, 'stalled PaperX export owns Xvfb and hack', paperx=renderer,
                        ffmpeg=encoder, descendants=sorted(descendants), argv=argv, watermark=watermark)
            direct = os.readlink(f'/proc/{encoder}/fd/0') == os.readlink(f'/proc/{renderer}/fd/1')
            require(direct == (not watermark), f'wrong pipe topology for stalled export (watermark {state})')
            if watermark:
                until('watermark thread running', compositor_alive)
            else:
                require(not compositor_alive(), 'unchecked export started a watermark thread')
            require(any(output.parent.glob('.runepaper-video-*.mp4')), 'partial export did not exist')
            require(output.read_bytes() == movie, 'partial export replaced the existing MP4')
            return (*pids, *sorted(descendants))

        def compositor_alive():
            for task in Path(f'/proc/{app.pid}/task').glob('*/comm'):
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    # Linux comm stores only the first 15 bytes of the thread name.
                    if task.read_text().strip() == 'video-compositor'[:15]:
                        return True
            return False

        def cleaned(pids):
            if any(Path(f'/proc/{pid}').exists() for pid in pids) or compositor_alive() or not no_temp_files():
                return False
            if a.source == 'paperx':
                # The fixture is a subreaper, so even an unsampled orphan (live
                # or zombie) remains visible here until after our assertion.
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    return not (P['descendants'](os.getpid()) - baseline)
                return False
            return True

        cancelled = stalled('start-export-to-cancel')
        push(d, f'cannot-change-watermark-while-busy-{state}', 'Animated RunePaper watermark')
        push(d, f'cancel-stalled-export-watermark-{state}', 'Cancel')
        until('Cancel reaped the pipeline and removed its temporary file', lambda: cleaned(cancelled))
        require(output.read_bytes() == movie and wallpapers(app) == [wallpaper] and launcher.read_bytes() == saved,
                'Cancel touched the MP4, wallpaper, or saved profile')
        quit_pids = stalled('start-export-to-quit')
        push(d, f'quit-stalled-export-watermark-{state}', 'Quit Papertoy Desktop')
        until('Quit reaped all children and cleaned the MP4',
              lambda: app.poll() == 0 and not live(wallpaper) and cleaned(quit_pids))
        require(output.read_bytes() == movie and launcher.read_bytes() == saved, 'Quit touched the MP4 or saved profile')
        stall_encoder.unlink()
        receipt(d, 'Cancel and Quit reaped both offline children and removed temporary files',
                watermark=watermark, studio=app.pid, cancelled=cancelled, quit=quit_pids,
                compositor_joined=watermark, previous_mp4_kept=True)
        return app.pid, wallpaper, *cancelled, *quit_pids

    app, wallpaper, saved = open_studio('studio', first=True)
    open_export_options('studio')
    P['A']['private_audio'](d, stack, virtual_sources=True)
    stopped = []
    for watermark in (False, True):
        before = output.stat().st_ino if output.exists() else None
        state = 'on' if watermark else 'off'
        if watermark:
            if stallable:
                app, wallpaper, saved = open_studio('studio-restarted')
                open_export_options('studio-restarted')
            push(d, 'enable-watermark', 'Animated RunePaper watermark')
        for marker in (trace, renderer_pipe, encoder_pipe):
            marker.unlink(missing_ok=True)
        with P['A']['watch'](d, f'offline-export-watermark-{state}', silent=True):
            push(d, f'start-export-watermark-{state}', 'Export MP4')
            until(f'atomically published MP4 (watermark {state})',
                  lambda: output.is_file() and output.stat().st_ino != before, timeout=90)
        require(wallpapers(app) == [wallpaper] and live(wallpaper) and launcher.read_bytes() == saved,
                'export interrupted wallpaper or changed the saved profile')
        until('temporary export files removed', no_temp_files)
        if a.source in ('pipes', 'drop'):
            argv = json.loads(trace.read_text())
            flag, value = ('--joints', 'teapot') if a.source == 'pipes' else ('--bundled-preset', '10-aurora-warp.milk')
            pairs = set(zip(argv, argv[1:]))
            expected = {(flag, value), ('--fps', '30')}
            if a.published_pipes_style:
                expected.remove((flag, value))
                expected.update({('--joints', 'crystal'), ('--camera', 'orbit'),
                                 ('--camera-speed', '1.5'), ('--pipe-radius', '1.25')})
                require('--glow' in argv, f'missing glow: {argv}')
            require(expected <= pairs
                    and not {'--audio', '--audio-source', '--status-fd', '--output', '--beat-clock'}.intersection(argv),
                    f'wrong native renderer arguments (watermark {state}): {argv}')
            shutil.copyfile(trace, d.logs / f'offline-engine-argv-{state}.json')
            receipt(d, 'native draft rendered without live flags', source=a.source, watermark=watermark, argv=argv)
        verify(d, output, ffmpeg, ffprobe, watermark)
        if a.source == 'paperx':
            verify_paperx_pixels(d, output, ffmpeg, watermark)
        if stallable:
            if a.source != 'paperx':
                direct = renderer_pipe.read_text() == encoder_pipe.read_text()
                require(direct == (not watermark), f'wrong renderer → encoder pipe (watermark {state})')
                receipt(d, 'Video pipe topology verified', watermark=watermark, direct_pipe=direct)
            stopped.extend(check_teardown(app, wallpaper, watermark))

    if stallable:
        return stopped
    if a.source == 'glsl':
        verify_watermark_pixels(d, ffmpeg)
        background = d.root / 'solid background.png'
        d.run(ffmpeg, '-v', 'error', '-f', 'lavfi', '-i', 'color=0x18ae53:s=64x128,format=rgb24',
              '-frames:v', '1', '-threads:v', '1', background)
        push(d, 'background-open-wallpaper', 'Wallpaper')
        push(d, 'background-select-transparent', 'Transparent')
        push(d, 'background-open-studio', 'Experimental')
        P['scroll_details'](d, 7)
        P['click_scene_widget'](d, 'focus-background-image', ['background', 'image', 'optional'])
        d.run('wtype', '-s', '100', '-d', '20', str(background), '-s', '100')
        output = output.with_name('Transparent-1920x1080.mp4')
        for watermark in (False, True):
            state = 'on' if watermark else 'off'
            push(d, f'background-toggle-watermark-{state}', 'Animated RunePaper watermark')
            before = output.stat().st_ino if output.exists() else None
            with P['A']['watch'](d, f'background-export-watermark-{state}', silent=True):
                push(d, f'start-background-export-{state}', 'Export MP4')
                until('published composited MP4',
                      lambda: output.is_file() and output.stat().st_ino != before, timeout=90)
            require(wallpapers(app) == [wallpaper] and live(wallpaper) and launcher.read_bytes() == saved,
                    'background export interrupted wallpaper or rewrote the profile')
            require(not list(output.parent.glob('.runepaper-video-*')), 'background export left partial outputs')
            verify(d, output, ffmpeg, ffprobe, watermark, background=True)
            verify_background_pixels(d, output, ffmpeg, watermark)
        if round7:
            export_scene_and_community(d, app, wallpaper, wallpapers, launcher, saved,
                                       scene_source, ffmpeg, ffprobe, trace, encoder_trace)
    push(d, 'quit-studio', 'Quit Papertoy Desktop')
    until('studio and wallpaper stopped', lambda: app.poll() == 0 and not live(wallpaper))
    return app.pid, wallpaper


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('package', 'egl-vendor', 'vulkan-icd', 'pipes', 'drop', 'paperx'):
        parser.add_argument('--' + name, type=lambda s: Path(s).resolve(strict=True), required=name == 'package')
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--silent', action='store_true', help='verify the default 10-second silent export')
    parser.add_argument('--published-pipes-style', action='store_true', help='exercise PaperPipes bb0a65c style controls')
    parser.add_argument('--source', choices=('glsl', 'pipes', 'drop', 'paperx'), default='glsl')
    args = parser.parse_args()
    if args.published_pipes_style and args.source != 'pipes':
        parser.error('--published-pipes-style requires --source pipes')
    if args.source == 'paperx' and not args.paperx and os.environ.get('RUNEPAPER_PAPERX'):
        args.paperx = Path(os.environ['RUNEPAPER_PAPERX']).resolve(strict=True)
    if args.source != 'glsl' and not getattr(args, args.source):
        parser.error(f'--source {args.source} requires --{args.source}')
    args.with_tray = False
    tools = [shutil.which(name) for name in ('ffmpeg', 'ffprobe')]
    require(all(tools), 'ffmpeg and ffprobe must be on PATH for this optional runtime test')
    logs = args.evidence.resolve()
    logs.mkdir(mode=0o700, parents=True)
    with tempfile.TemporaryDirectory(prefix='pv-') as root, contextlib.ExitStack() as stack:
        if args.source == 'paperx':
            require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
            stack.callback(P['reap'])
        d = F['Desktop'](Path(root), logs, args)
        pids = exercise(d, stack, *[Path(tool).resolve() for tool in tools])
    require(not Path(root).exists() and not any(map(live, pids)), 'video export fixture survived cleanup')
    receipt(d, 'PASS: packaged video export', stopped=pids, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
