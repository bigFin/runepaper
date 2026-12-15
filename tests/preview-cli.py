#!/usr/bin/env python3
"""Check packaged still, silent live and simulated live previews without Wayland."""

import argparse
import os
import select
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('helper')
p.add_argument('--baseline-final-newline', action='store_true',
               help='test the published bring-up renderer without asserting unterminated GLSL parity')
p.add_argument('--auto-backend', choices=['gpu', 'software'],
               help='assert the selected backend for automatic Live preview')
args = p.parse_args()
helper = args.helper
source = b"""void mainImage(out vec4 color, in vec2 p) {
    bool still = iResolution.xy == vec2(384.0, 216.0) &&
        iTime == 0.75 && iTimeDelta == 0.0 && iFrame == 0 &&
        iAudioBands == vec4(0.0) && iAudioActive == 0.0;
    color = !still ? vec4(0, 1, 0, 1) :
        p.y > 108.0 ? vec4(1, 0, 0, 0.5) : vec4(0, 0, 1, 0.5);
}
"""
header = b"papertoy-preview/1 384 216 rgba8\n"


def render(code):
    return subprocess.run([helper, "--preview-glsl"], input=code, capture_output=True, timeout=8)


frame = render(source)
assert frame.returncode == 0, frame.stderr.decode(errors="replace")
assert b"llvmpipe" in frame.stderr, frame.stderr
assert frame.stdout.startswith(header)
assert frame.stdout[len(header):] == (b"\xff\0\0\xff" * (384 * 108)
                                     + b"\0\0\xff\xff" * (384 * 108))
if args.baseline_final_newline:
    print('OPEN: unterminated GLSL parity was not asserted in this bring-up run')
else:
    unterminated = render(source.rstrip(b"\n"))
    assert unterminated.returncode == 0 and unterminated.stdout == frame.stdout, unterminated.stderr
invalid = render(b"this is not GLSL\n")
assert invalid.returncode == 2 and not invalid.stdout, invalid
at_limit = render(source.ljust(1024 * 1024, b" "))
assert at_limit.returncode == 0 and at_limit.stdout == frame.stdout, at_limit.stderr
oversized = render(b" " * (1024 * 1024 + 1))
assert oversized.returncode == 4 and not oversized.stdout, oversized
print("PASS: packaged still, exact opaque top-down RGBA, fixed time, silent audio, GLSL diagnostics, input cap")

stream_header = b"papertoy-live/1 384 216 rgba8\n"
animation = b"""void mainImage(out vec4 c, in vec2 p) {
    bool silent = iAudioActive == 0.0 && iAudioBands == vec4(0);
    c = silent && iFrame > 0 && iTime > 0.0 ? vec4(0,1,0,1) : vec4(0,0,1,1);
}
"""

def exact(stream, length, timeout=8):
    end = time.monotonic() + timeout
    data = bytearray()
    while len(data) < length:
        left = end - time.monotonic()
        assert left > 0 and select.select([stream], [], [], left)[0], "live frame timed out"
        chunk = os.read(stream.fileno(), length - len(data))
        assert chunk, "live helper closed before returning the frame"
        data.extend(chunk)
    return bytes(data)


params = '016400000046008700640000'
beat = ['--preview-test-beat', params]
channel = '--preview-test-beat-channel0'
meter = '--preview-meter'
bad = []
for mode in ('--validate-glsl', '--preview-glsl', '--preview-still', '--preview-live',
             '--export-still', '--export-still-glsl', '--format-glsl'):
    prefix = [mode, '100', '100'] if mode.startswith('--export') else [mode]
    bad.extend(prefix + flags for flags in (beat, [channel], [meter]))
for mode in ('--preview-live-glsl', '--preview-live-auto-glsl'):
    bad.extend([mode, *flags] for flags in (
        [channel], [*beat, channel, '--bundle'], [meter, meter], beat * 2,
        [*beat, channel, channel], ['--bundle', '--bundle'], ['--preview-test-beat']))
    bad.extend([mode, '--preview-test-beat', value] for value in (
        params[:-1], params + '0', 'G' + params[1:], '02' + params[2:], params[:-1] + '1'))
for flags in bad:
    result = subprocess.run([helper, *flags], input=animation, capture_output=True, timeout=4)
    assert result.returncode == 3 and not result.stdout and not result.stderr, (flags, result)
print(f"PASS: {len(bad)} invalid and non-live simulated audio options rejected")

meter_header = b"papertoy-live/2 384 216 rgba8 meter8\n"
meter_shader = b"""void mainImage(out vec4 c, in vec2 p) {
    c = vec4(iAudioLevel, iAudioBass, iAudioMid, 1.);
    if (p.x > 1.) c = vec4(iAudioTreble, iAudioBeat, iAudioImpact, 1.);
    if (p.x > 2.) c = vec4(iAudioEnergy, iAudioActive, float(iChannelResolution[0].x == 512.), 1.);
}
"""
for mode in ("--preview-live-glsl", "--preview-live-auto-glsl"):
    # A file lets us inspect driver diagnostics after terminating a streaming
    # process without a PIPE that can fill while we wait for its frames.
    diagnostics = tempfile.TemporaryFile()
    with subprocess.Popen([helper, mode], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=diagnostics) as live, diagnostics:
        try:
            live.stdin.write(animation if args.baseline_final_newline else animation.rstrip(b"\n"))
            live.stdin.close()
            assert exact(live.stdout, len(stream_header)) == stream_header
            assert exact(live.stdout, 384 * 216 * 4) == b"\0\0\xff\xff" * (384 * 216)
            assert exact(live.stdout, 384 * 216 * 4) == b"\0\xff\0\xff" * (384 * 216)
        finally:
            live.terminate()
            live.wait(timeout=5)
        diagnostics.seek(0)
        text = diagnostics.read().decode(errors='replace')
        backend, = [line for line in text.splitlines() if line.startswith('papertoy-preview/1: ')]
        expected = 'software' if mode == '--preview-live-glsl' else args.auto_backend
        if expected:
            assert ('llvmpipe' in backend) == (expected == 'software'), backend
    print(f"PASS: {mode} advances time and frame with silent audio ({backend})")
    for flags in ([meter], [*beat, meter, channel]):
        with subprocess.Popen([helper, mode, *flags], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as live:
            try:
                live.stdin.write(meter_shader)
                live.stdin.close()
                assert exact(live.stdout, len(meter_header)) == meter_header
                samples = set()
                for _ in range(4):
                    sample = exact(live.stdout, 8)
                    frame = exact(live.stdout, 384 * 216 * 4)
                    assert frame[3::4] == b'\xff' * (384 * 216)
                    rgb = frame[:3] + frame[4:7] + frame[8:10]
                    assert all(abs(x-y) <= 1 for x, y in zip(sample, rgb)), (sample, rgb)
                    if channel in flags:
                        assert sample[7] == frame[10] == 255
                    else:
                        assert sample == bytes(8)
                    samples.add(sample)
                assert (len(samples) > 1) == (channel in flags)
            finally:
                live.terminate()
    print(f"PASS: {mode} silent meter, Test beat channel 0 and all eight synchronized values")

unformatted = b"void mainImage(out vec4 c,in vec2 p){c=vec4(1);}\n"
formatted = subprocess.run(
    [helper, "--format-glsl"], input=unformatted, capture_output=True, timeout=4,
)
assert formatted.returncode == 0, formatted.stderr
assert b"\n    c = vec4(1);\n" in formatted.stdout, formatted.stdout
assert render(formatted.stdout).returncode == 0
broken = subprocess.run(
    [helper, "--format-glsl"], input=b"void mainImage() { vec4( ; }\n",
    capture_output=True, timeout=4,
)
assert broken.returncode != 0 and not broken.stdout and broken.stderr
print("PASS: sandboxed GLSL formatter accepts valid input and rejects broken syntax")
