#!/usr/bin/env python3
"""Validate the offline collection and measure actual Mesa-rendered shader frames."""

import argparse
import os
from pathlib import Path
import re
import select
import statistics
import subprocess
import time

CATALOG = {
    'AnalogWaves', 'CosmicNebula', 'CyberRain', 'EmeraldCathedral',
    'BioluminescentReef', 'DriftField', 'EverforestMist', 'JadeRibbons',
    'LiquidObsidian', 'PrismCaustics', 'RuneDodeca', 'SacredGeometry',
    'SolarisRings', 'SynthGridHorizon', 'TideCaustics', 'VelvetAurora',
}
GRAPH_SOURCES = {
    'InkCurrents', 'MossTuring', 'PhosphorTrails', 'RippleBasin',
    'feedback-common', 'feedback-halo-b', 'ink-current-a', 'moss-turing-a',
    'phosphor-trails-a', 'ripple-basin-a',
}
REACTIVE = CATALOG - {'DriftField', 'JadeRibbons', 'RuneDodeca', 'SolarisRings', 'TideCaustics'}
BEAT = '016400000046008700640000'
LIVE = (384, 216)
WIDE = (504, 216)


def read_exactly(stream, size):
    deadline = time.monotonic() + 30
    data = bytearray()
    while len(data) < size:
        left = deadline - time.monotonic()
        assert left > 0 and select.select([stream], [], [], left)[0], 'live preview timed out'
        chunk = os.read(stream.fileno(), size - len(data))
        assert chunk, 'live preview ended before the frame'
        data.extend(chunk)
    return bytes(data)


def live_frame(helper, source, diagnostics, beat):
    w, h = LIVE
    header = f'papertoy-live/2 {w} {h} rgba8 meter8\n'.encode()
    flags = ['--preview-test-beat', BEAT] if beat else []
    with diagnostics.open('wb') as log, subprocess.Popen(
        [helper, '--preview-live-glsl', '--preview-meter', *flags], stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=log, bufsize=0,
    ) as process:
        try:
            process.stdin.write(source)
            process.stdin.close()
            assert read_exactly(process.stdout, len(header)) == header
            meter = read_exactly(process.stdout, 8)
            frame = read_exactly(process.stdout, w * h * 4)
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    if beat:
        assert meter[7] == 255 and max(meter[:7]) > 0, meter.hex()
    else:
        assert meter == bytes(8), meter.hex()
    assert 'llvmpipe' in diagnostics.read_text(), diagnostics
    return frame


def ultrawide(helper, source, logs, size, beat):
    # The real Test Beat CLI has a fixed 384×216 framebuffer. Render the
    # larger virtual framebuffer in tiles at identical time and beat phase,
    # not by stretching a 16:9 image or faking the audio uniforms.
    w, h = size
    tw, th = LIVE
    frame = bytearray(w * h * 4)
    source = re.sub(rb'\bmainImage\b', b'communityImage', source)
    for top in range(0, h, th):
        for left in range(0, w, tw):
            prefix = f'#define iResolution vec3({w}.0,{h}.0,1.0)\n'.encode()
            suffix = (f'\n#undef iResolution\n'
                      'void mainImage(out vec4 color, vec2 pixel) {\n'
                      f'    communityImage(color, pixel + vec2({left}.0,{h - top - th}.));\n'
                      '}\n').encode()
            tile = live_frame(helper, prefix + source + suffix,
                              logs.with_name(f'{logs.stem}-{left}-{top}.log'), beat)
            span = min(w - left, tw) * 4
            for y in range(min(h - top, th)):
                offset = ((y + top) * w + left) * 4
                frame[offset:offset + span] = tile[y * tw * 4:y * tw * 4 + span]
    return frame


def rgb_bytes(frame):
    rgb = bytearray(len(frame) // 4 * 3)
    for axis in range(3):
        rgb[axis::3] = frame[axis::4]
    return bytes(rgb)


def spatial_variance(frame, size, path):
    assert len(frame) == size[0] * size[1] * 4 and frame[3::4] == b'\xff' * (size[0] * size[1])
    channels = [frame[axis::4] for axis in range(3)]
    result = statistics.mean(statistics.pvariance(channel) for channel in channels)
    rgb = rgb_bytes(frame)
    path.write_bytes(f'P6\n{size[0]} {size[1]}\n255\n'.encode() + rgb)
    assert result > 100.0, (path, result)
    return result, rgb


def difference(a, b):
    assert len(a) == len(b)
    return sum(abs(x - y) for x, y in zip(a, b)) / len(a)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('helper', type=lambda path: Path(path).resolve(strict=True))
    p.add_argument('--evidence', type=Path, required=True)
    args = p.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=False)
    catalog = Path(__file__).resolve().parents[1] / 'desktop/companion/community'
    # round9-package.py exercises these passes as complete compiled graphs.
    assert {f.stem for f in catalog.glob('*.glsl')} == CATALOG | GRAPH_SOURCES
    sources = {name: (catalog / f'{name}.glsl').read_bytes() for name in sorted(CATALOG)}

    for name, source in sources.items():
        result = subprocess.run([args.helper, '--validate-glsl'], input=source,
                                capture_output=True, timeout=30)
        (args.evidence / f'{name}-validate.log').write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, (name, result.stderr)
        print(f'PASS: {name} --validate-glsl', flush=True)

    print('Shader | 16:9 silent | 16:9 beat | 16:9 delta | 21:9 silent | 21:9 beat | 21:9 delta | 9:21 silent | 9:21 beat | 9:21 delta')
    silent_frames = []
    beat_frames = []
    for name in sorted(CATALOG):
        source = sources[name]
        for mode, beat in [('silent', False), ('beat', True)]:
            # Keep the original live path covered with the unmodified shader.
            stem = args.evidence / f'{name}-live-{mode}'
            frame = live_frame(args.helper, source, stem.with_suffix('.log'), beat)
            _, rgb = spatial_variance(frame, LIVE, stem.with_suffix('.ppm'))
            if name in REACTIVE:
                (beat_frames if beat else silent_frames).append(rgb)
        # Hold time constant in both streams: a changed pixel is due to audio,
        # not a different wall-clock start or a step in the silent animation.
        fixed = b'#define iTime 0.75\n' + source + b'#undef iTime\n'
        columns = []
        for aspect, size in [('standard', LIVE), ('landscape', WIDE), ('portrait', WIDE[::-1])]:
            rgbs = []
            for mode, beat in [('silent', False), ('beat', True)]:
                stem = args.evidence / f'{name}-{aspect}-{mode}'
                if size == LIVE:
                    frame = live_frame(args.helper, fixed, stem.with_suffix('.log'), beat)
                else:
                    frame = ultrawide(args.helper, fixed, stem.with_suffix('.log'), size, beat)
                variance, rgb = spatial_variance(frame, size, stem.with_suffix('.ppm'))
                rgbs.append(rgb)
                columns.append(variance)
            delta = difference(*rgbs)
            if name in REACTIVE:
                assert delta > 1.0, (name, aspect, delta)
            else:
                assert delta == 0, (name, aspect, delta)
            columns.append(delta)
        print(name + ''.join(f' | {v:.2f}' for v in columns), flush=True)

        for aspect, size in [('landscape', (1008, 432)), ('portrait', (432, 1008))]:
            # In addition to the tiled beat matrix, exercise full native-size
            # silent framebuffer export with the unmodified source.
            stem = args.evidence / f'{name}-{aspect}-native-still'
            result = subprocess.run([args.helper, '--export-still-glsl', *map(str, size)],
                                    input=source, capture_output=True, timeout=30)
            stem.with_suffix('.log').write_bytes(result.stderr)
            header = f'papertoy-still/1 {size[0]} {size[1]} rgba8\n'.encode()
            assert result.returncode == 0 and result.stdout.startswith(header), (name, result.stderr)
            assert b'llvmpipe' in result.stderr, result.stderr
            spatial_variance(result.stdout[len(header):], size, stem.with_suffix('.ppm'))

    for mode, frames in [('silent', silent_frames), ('beat', beat_frames)]:
        minimum = min(difference(a, b) for i, a in enumerate(frames) for b in frames[:i])
        assert minimum > 10.0, (mode, minimum)
        print(f'{mode}: minimum pairwise RGB delta across distinct shaders = {minimum:.2f}')
    print(f'PASS: {len(CATALOG)} GLSL validations, {2 * len(CATALOG)} unmodified live frames, '
          f'{6 * len(CATALOG)} fixed-time live samples '
          f'(three aspect ratios × silent/beat), {2 * len(CATALOG)} native ultrawide silent stills')


if __name__ == '__main__':
    main()
