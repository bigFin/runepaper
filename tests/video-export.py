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


def verify(d, movie, ffmpeg, ffprobe):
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
    shutil.copyfile(movie, d.logs / movie.name)
    (d.logs / 'ffprobe.json').write_text(json.dumps(streams, indent=2) + '\n')
    receipt(d, 'MP4 decoded', codecs=codecs, frames=30 * seconds, duration=streams['format']['duration'],
            size=[video['width'], video['height']])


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
    shader.write_text('void mainImage(out vec4 c, in vec2 p) { c = vec4(1., 0., 1., 1.); }\n')
    wav = d.root / 'synthetic tone.wav'
    tone(wav)
    private_bin = d.root / 'export-tools'
    private_bin.mkdir()
    stall_encoder = d.root / 'stall-encoder'
    encoder_pid = d.root / 'encoder-pid'
    if a.source == 'pipes' and not a.silent:
        # Hold the pipe open without reading so the real renderer is stuck on
        # stdout. Other runs, including the finished MP4 below, exec ffmpeg.
        encoder = private_bin / 'ffmpeg'
        encoder.write_text(f'#!{sys.executable}\nimport os, pathlib, signal, sys\n'
                           f'if pathlib.Path({str(stall_encoder)!r}).exists():\n'
                           '    pathlib.Path(sys.argv[-1]).write_bytes(b"partial")\n'
                           f'    pathlib.Path({str(encoder_pid)!r}).write_text(str(os.getpid()))\n'
                           '    signal.pause()\n'
                           f'os.execv({str(ffmpeg)!r}, [{str(ffmpeg)!r}, *sys.argv[1:]])\n')
        encoder.chmod(0o700)
    else:
        (private_bin / 'ffmpeg').symlink_to(ffmpeg)
    flags = []
    trace = d.logs / 'offline-engine-argv.json'
    if a.source != 'glsl':
        bin_ = getattr(a, a.source)
        proxy = d.root / 'trace-native-engine'
        proxy.write_text(f'#!{sys.executable}\nimport os, pathlib, sys, json\n'
                         'args = sys.argv[1:]\n'
                         f'if "--render-frames" in args: pathlib.Path({str(trace)!r}).write_text(json.dumps(args))\n'
                         f'os.execv({str(bin_)!r}, [{str(bin_)!r}, *args])\n')
        proxy.chmod(0o700)
        flags = ['--pipes-renderer' if a.source == 'pipes' else '--drop-renderer', proxy]
    app = stack.enter_context(d.process('studio', wrapper, '--output', F['PEER'],
                                        *flags, extra={**extra, 'PATH': str(private_bin)}, service=False))
    n = F['window'](d, app.pid)
    require(Path(f'/proc/{app.pid}/exe').resolve() == app_bin, 'wrong companion')
    F['sway'](d, f'[con_id={n["id"]}]', 'resize', 'set', '1150', '740')
    F['sway'](d, f'[con_id={n["id"]}]', 'move', 'position', 'center')
    receipt(d, 'packaged studio', wrapper=str(wrapper), companion=str(app_bin), renderer=str(renderer),
            ffmpeg=str(ffmpeg), ffprobe=str(ffprobe))

    push(d, 'select-local-shader', 'Magenta')
    push(d, 'apply-wallpaper', 'Apply wallpaper')
    launcher = d.config / 'papertoy/launcher.toml'
    until('saved wallpaper', launcher.is_file)
    saved = launcher.read_bytes()
    real_renderer = renderer.with_name('.papertoy-wrapped').resolve(strict=True)

    def wallpapers():
        children = []
        for pid in P['direct'](app.pid):
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                proc = Path(f'/proc/{pid}')
                if (proc.joinpath('exe').resolve(strict=True) == real_renderer
                        and b'--render-frames' not in proc.joinpath('cmdline').read_bytes().split(b'\x00')):
                    children.append(pid)
        return children

    wallpaper, = until('packaged wallpaper running', wallpapers)
    if a.source == 'pipes':
        push(d, 'open-pipes-draft', '3D Pipes')
        push(d, 'set-teapot-joints', 'Teapot')
    elif a.source == 'drop':
        push(d, 'open-milkdrop-draft', 'MilkDrop')
        push(d, 'open-deck-a-starters', 'Pick Starter')
        push(d, 'select-aurora', 'Aurora Warp')
    push(d, 'open-experimental', 'Experimental')
    push(d, 'open-export-options', 'Show export options')
    if a.source != 'glsl':
        push(d, 'pick-export-engine', '3D Pipes' if a.source == 'pipes' else 'MilkDrop')
    if not a.silent:
        push(d, 'focus-wav-input', 'Leave blank for a silent video')
        d.run('wtype', '-s', '100', '-d', '20', str(wav), '-s', '100')
    stem = {'glsl': 'Magenta', 'pipes': '3d-pipes', 'drop': 'milkdrop'}[a.source]
    output = launcher.parent / f'exports/{stem}-1920x1080.mp4'
    P['A']['private_audio'](d, stack, virtual_sources=True)
    with P['A']['watch'](d, 'offline-export', silent=True):
        push(d, 'start-export', 'Export MP4')
        until('atomically published MP4', output.is_file, timeout=90)
    require(wallpapers() == [wallpaper] and live(wallpaper) and launcher.read_bytes() == saved,
            'export interrupted wallpaper or changed the saved profile')
    require(sorted(output.parent.iterdir()) == [output], 'temporary output leaked')
    if a.source != 'glsl':
        argv = json.loads(trace.read_text())
        flag, value = ('--joints', 'teapot') if a.source == 'pipes' else ('--bundled-preset', '10-aurora-warp.milk')
        require(argv[argv.index(flag)+1] == value and argv[argv.index('--fps')+1] == '30'
                and not {'--audio', '--audio-source', '--status-fd', '--output'}.intersection(argv), str(argv))
        receipt(d, 'native draft rendered without live flags', source=a.source, argv=argv)
    verify(d, output, ffmpeg, ffprobe)
    if a.source == 'pipes' and not a.silent:
        movie = output.read_bytes()
        stall_encoder.touch()

        def stalled(label):
            encoder_pid.unlink(missing_ok=True)
            push(d, label, 'Export MP4')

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
            require(any(output.parent.glob('.runepaper-video-*.mp4')), 'partial export did not exist')
            require(output.read_bytes() == movie, 'partial export replaced the existing MP4')
            return pids

        def cleaned(pids):
            return not any(Path(f'/proc/{pid}').exists() for pid in pids) and list(output.parent.iterdir()) == [output]

        cancelled = stalled('start-export-to-cancel')
        push(d, 'cancel-stalled-export', 'Cancel')
        until('Cancel reaped the pipeline and removed its temporary file', lambda: cleaned(cancelled))
        require(output.read_bytes() == movie and wallpapers() == [wallpaper], 'Cancel touched the MP4 or wallpaper')
        quit_pids = stalled('start-export-to-quit')
        push(d, 'quit-stalled-export', 'Quit Papertoy Desktop')
        until('Quit reaped all children and cleaned the MP4',
              lambda: app.poll() == 0 and not live(wallpaper) and cleaned(quit_pids))
        require(output.read_bytes() == movie, 'Quit touched the MP4')
        receipt(d, 'Cancel and Quit reaped both offline children without replacing the MP4',
                cancelled=cancelled, quit=quit_pids)
        return app.pid, wallpaper, *cancelled, *quit_pids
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
