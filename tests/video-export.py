#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Drive the packaged Experimental video studio on private headless Sway."""
import argparse
import contextlib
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
import wave

P = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F = P['F']
until, require, receipt, live, push = (F[k] for k in ('until', 'require', 'receipt', 'live', 'push'))


def tone(path):
    with wave.open(str(path), 'wb') as wav:
        wav.setparams((1, 2, 48000, 0, 'NONE', 'not compressed'))
        wav.writeframes(b''.join(struct.pack('<h', int(12000 * math.sin(2 * math.pi * 440 * i / 48000)))
                                 for i in range(48000)))


def verify(d, movie, ffmpeg, ffprobe, watermark):
    streams = json.loads(d.run(ffprobe, '-v', 'error', '-show_streams', '-show_format',
                               '-of', 'json', movie))
    video = streams['streams'][0]
    codecs = [stream['codec_name'] for stream in streams['streams']]
    expected_codecs, seconds = (['h264'], 10) if d.args.silent else (['h264', 'aac'], 1)
    require(codecs == expected_codecs, f'wrong MP4 codecs: {codecs}')
    require((video['width'], video['height'], video['avg_frame_rate']) == (1920, 1080, '30/1'),
            'wrong resolution or frame rate')
    require(int(video['nb_frames']) == 30 * seconds
            and seconds - .02 <= float(streams['format']['duration']) <= seconds + .05,
            'WAV or silent duration did not control the exported duration')
    subprocess.run([ffmpeg, '-v', 'error', '-xerror', '-i', movie, '-f', 'null', '-'],
                   env=d.env, timeout=45, check=True)
    state = 'on' if watermark else 'off'
    shutil.copyfile(movie, d.logs / f'watermark-{state}.mp4')
    (d.logs / f'ffprobe-{state}.json').write_text(json.dumps(streams, indent=2) + '\n')
    receipt(d, 'MP4 decoded', watermark=watermark, codecs=codecs, frames=30 * seconds, duration=streams['format']['duration'],
            size=[video['width'], video['height']])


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
    wav = d.root / 'synthetic tone.wav'
    tone(wav)
    private_bin = d.root / 'export-tools'
    private_bin.mkdir()
    stall_encoder = d.root / 'stall-encoder'
    encoder_pid = d.root / 'encoder-pid'
    encoder_pipe = d.root / 'encoder-pipe'
    renderer_pipe = d.root / 'renderer-pipe'
    stallable = a.source == 'pipes' and not a.silent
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
    else:
        (private_bin / 'ffmpeg').symlink_to(ffmpeg)
    flags = []
    trace = d.root / 'offline-engine-argv.json'
    if a.source != 'glsl':
        bin_ = getattr(a, a.source)
        proxy = d.root / 'trace-native-engine'
        proxy.write_text(f'#!{sys.executable}\nimport os, pathlib, sys, json\n'
                         'args = sys.argv[1:]\n'
                         'if "--render-frames" in args:\n'
                         f'    pathlib.Path({str(trace)!r}).write_text(json.dumps(args))\n'
                         f'    pathlib.Path({str(renderer_pipe)!r}).write_text(os.readlink("/proc/self/fd/1"))\n'
                         f'os.execv({str(bin_)!r}, [{str(bin_)!r}, *args])\n')
        proxy.chmod(0o700)
        flags = ['--pipes-renderer' if a.source == 'pipes' else '--drop-renderer', proxy]
    launcher = d.config / 'papertoy/launcher.toml'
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
            push(d, f'{name}-select-local-shader', 'Magenta')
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
            push(d, f'{name}-set-teapot-joints', 'Teapot')
        elif a.source == 'drop':
            push(d, f'{name}-open-milkdrop-draft', 'MilkDrop')
            push(d, f'{name}-open-deck-a-starters', 'Pick Starter')
            push(d, f'{name}-select-aurora', 'Aurora Warp')
        push(d, f'{name}-open-experimental', 'Experimental')
        push(d, f'{name}-open-export-options', 'Show export options')
        if a.source != 'glsl':
            push(d, f'{name}-pick-export-engine', '3D Pipes' if a.source == 'pipes' else 'MilkDrop')
        if not a.silent:
            push(d, f'{name}-focus-wav-input', 'Leave blank for a silent video')
            d.run('wtype', '-s', '100', '-d', '20', str(wav), '-s', '100')
        else:
            # The extra duration input pushes Export MP4 below the viewport.
            P['scroll_details'](d, 7)

    stem = {'glsl': 'Magenta', 'pipes': '3d-pipes', 'drop': 'milkdrop'}[a.source]
    output = launcher.parent / f'exports/{stem}-1920x1080.mp4'

    def no_temp_files():
        return (sorted(output.parent.iterdir()) == [output]
                and not list(Path(d.env['TMPDIR']).glob('runepaper-video-shader-*')))

    def check_teardown(app, wallpaper, watermark):
        state = 'on' if watermark else 'off'
        movie = output.read_bytes()
        stall_encoder.touch()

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
            direct = os.readlink(f'/proc/{encoder}/fd/0') == os.readlink(f'/proc/{renderer}/fd/1')
            require(direct == (not watermark), f'wrong pipe topology for stalled export (watermark {state})')
            if watermark:
                until('watermark thread running', compositor_alive)
            else:
                require(not compositor_alive(), 'unchecked export started a watermark thread')
            require(any(output.parent.glob('.runepaper-video-*.mp4')), 'partial export did not exist')
            require(output.read_bytes() == movie, 'partial export replaced the existing MP4')
            return pids

        def compositor_alive():
            for task in Path(f'/proc/{app.pid}/task').glob('*/comm'):
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    if task.read_text().strip() == 'video-watermark':
                        return True
            return False

        def cleaned(pids):
            return (not any(Path(f'/proc/{pid}').exists() for pid in pids)
                    and not compositor_alive() and no_temp_files())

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
        if a.source != 'glsl':
            argv = json.loads(trace.read_text())
            flag, value = ('--joints', 'teapot') if a.source == 'pipes' else ('--bundled-preset', '10-aurora-warp.milk')
            require((flag, value) in zip(argv, argv[1:]) and ('--fps', '30') in zip(argv, argv[1:])
                    and not {'--audio', '--audio-source', '--status-fd', '--output'}.intersection(argv),
                    f'wrong native renderer arguments (watermark {state}): {argv}')
            shutil.copyfile(trace, d.logs / f'offline-engine-argv-{state}.json')
            receipt(d, 'native draft rendered without live flags', source=a.source, watermark=watermark, argv=argv)
        verify(d, output, ffmpeg, ffprobe, watermark)
        if stallable:
            direct = renderer_pipe.read_text() == encoder_pipe.read_text()
            require(direct == (not watermark), f'wrong renderer → encoder pipe (watermark {state})')
            receipt(d, 'Video pipe topology verified', watermark=watermark, direct_pipe=direct)
            stopped.extend(check_teardown(app, wallpaper, watermark))

    if stallable:
        return stopped
    if a.source == 'glsl':
        verify_watermark_pixels(d, ffmpeg)
    push(d, 'quit-studio', 'Quit Papertoy Desktop')
    until('studio and wallpaper stopped', lambda: app.poll() == 0 and not live(wallpaper))
    return app.pid, wallpaper


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('package', 'egl-vendor', 'vulkan-icd', 'pipes', 'drop'):
        parser.add_argument('--' + name, type=lambda s: Path(s).resolve(strict=True), required=name == 'package')
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--silent', action='store_true', help='verify the default 10-second silent export')
    parser.add_argument('--source', choices=('glsl', 'pipes', 'drop'), default='glsl')
    args = parser.parse_args()
    if args.source != 'glsl' and not getattr(args, args.source):
        parser.error(f'--source {args.source} requires --{args.source}')
    args.with_tray = False
    tools = [shutil.which(name) for name in ('ffmpeg', 'ffprobe')]
    require(all(tools), 'ffmpeg and ffprobe must be on PATH for this optional runtime test')
    logs = args.evidence.resolve()
    logs.mkdir(mode=0o700, parents=True)
    with tempfile.TemporaryDirectory(prefix='pv-') as root, contextlib.ExitStack() as stack:
        d = F['Desktop'](Path(root), logs, args)
        pids = exercise(d, stack, *[Path(tool).resolve() for tool in tools])
    require(not Path(root).exists() and not any(map(live, pids)), 'video export fixture survived cleanup')
    receipt(d, 'PASS: packaged video export', stopped=pids, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
