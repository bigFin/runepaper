#!/usr/bin/env python3
"""Validate the offline collection and measure actual Mesa-rendered shader frames."""

import argparse
import os
from pathlib import Path
import select
import statistics
import subprocess
import time

CATALOG = {
    'BioluminescentReef', 'DriftField', 'EverforestMist', 'JadeRibbons',
    'LiquidObsidian', 'PrismCaustics', 'RuneDodeca', 'SacredGeometry',
    'SolarisRings', 'SynthGridHorizon', 'TideCaustics', 'VelvetAurora',
}
NEW = CATALOG - {'DriftField', 'JadeRibbons', 'RuneDodeca', 'SolarisRings', 'TideCaustics'}
BEAT = '016400000046008700640000'
WIDE = (1008, 432)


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
    header = b'papertoy-live/2 384 216 rgba8 meter8\n'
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
            frame = read_exactly(process.stdout, 384 * 216 * 4)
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
    assert {f.stem for f in catalog.glob('*.glsl')} == CATALOG
    sources = {name: (catalog / f'{name}.glsl').read_bytes() for name in sorted(CATALOG)}

    for name, source in sources.items():
        result = subprocess.run([args.helper, '--validate-glsl'], input=source,
                                capture_output=True, timeout=30)
        (args.evidence / f'{name}-validate.log').write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, (name, result.stderr)
        print(f'PASS: {name} --validate-glsl', flush=True)

    print('Shader | Silent variance | Beat variance | Beat RGB delta | 21:9 variance | 9:21 variance')
    silent_frames = []
    beat_frames = []
    for name in sorted(NEW):
        source = sources[name]
        # Hold time constant in both streams: a changed pixel is due to audio,
        # not a different wall-clock start or a step in the silent animation.
        fixed = b'#define iTime 0.75\n' + source + b'#undef iTime\n'
        variances = []
        rgbs, fixed_frames = [], []
        for mode, beat in [('silent', False), ('beat', True)]:
            frame = live_frame(args.helper, source, args.evidence / f'{name}-{mode}.log', beat)
            variance, rgb = spatial_variance(frame, (384, 216), args.evidence / f'{name}-{mode}.ppm')
            variances.append(variance)
            rgbs.append(rgb)
            fixed_frames.append(live_frame(args.helper, fixed,
                                           args.evidence / f'{name}-{mode}-fixed-time.log', beat))
        delta = difference(*(rgb_bytes(frame) for frame in fixed_frames))
        assert delta > 1.0, (name, delta)
        silent_frames.append(rgbs[0])
        beat_frames.append(rgbs[1])
        for mode, size in [('landscape', WIDE), ('portrait', WIDE[::-1])]:
            result = subprocess.run([args.helper, '--export-still-glsl', *map(str, size)],
                                    input=source, capture_output=True, timeout=30)
            (args.evidence / f'{name}-{mode}.log').write_bytes(result.stderr)
            header = f'papertoy-still/1 {size[0]} {size[1]} rgba8\n'.encode()
            assert result.returncode == 0 and result.stdout.startswith(header), (name, result.stderr)
            assert b'llvmpipe' in result.stderr, result.stderr
            variance, _ = spatial_variance(result.stdout[len(header):], size,
                                            args.evidence / f'{name}-{mode}.ppm')
            variances.append(variance)
        print(f'{name} | {variances[0]:.2f} | {variances[1]:.2f} | {delta:.2f} | '
              f'{variances[2]:.2f} | {variances[3]:.2f}', flush=True)

    for mode, frames in [('silent', silent_frames), ('beat', beat_frames)]:
        minimum = min(difference(a, b) for i, a in enumerate(frames) for b in frames[:i])
        assert minimum > 10.0, (mode, minimum)
        print(f'{mode}: minimum pairwise RGB delta across distinct shaders = {minimum:.2f}')
    print('PASS: 12 GLSL validations, 14 live frames, 14 fixed-time live samples, 14 ultrawide stills')


if __name__ == '__main__':
    main()
