#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Drive the packaged live desktop meter on private Sway and PipeWire.

Needs the desktop-package.py fixture tools plus strace and pw-play. Trace the
real packaged renderer as a descendant; do not substitute a protocol proxy.
"""
import argparse
import array
import contextlib
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path
import re
import runpy
import select
import signal
import struct
import subprocess
import sys
import tempfile
import time
import wave

P = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F, S, A = (P[k] for k in ('F', 'S', 'A'))
until, require, receipt, live, push = (F[k] for k in ('until', 'require', 'receipt', 'live', 'push'))
PACKET = re.compile(r'^(\d+\.\d+) (read\(0|write\(1), "((?:\\x[0-9a-f]{2})+)".* = (\d+)$')
EXEC = re.compile(r'\bexecve\("((?:\\x[0-9a-f]{2})+)"')
COLORS = {'Bass': (59, 196, 163), 'Mid': (66, 163, 237),
          'Treble': (169, 132, 245), 'Kick': (247, 152, 77)}


def packet_bytes(escaped):
    return bytes.fromhex(escaped.replace(r'\x', ' '))


def records(trace):
    messages = []
    if not trace.exists():
        return messages
    for line in trace.read_text().splitlines():
        if match := PACKET.match(line):
            when, direction, payload, size = match.groups()
            raw = packet_bytes(payload)[:int(size)]
            if len(raw) < 16 or not raw.startswith(b'PT'):
                continue
            _, version, op, ident, length = struct.unpack('>2sBBQI', raw[:16])
            messages.append((float(when), direction, version, op, ident, length, list(raw[16:])))
    return messages


def recorder_execs(logs):
    pids = set()
    for trace in logs.glob('trace.*'):
        for line in trace.read_text().splitlines():
            match = EXEC.search(line)
            if match and b'pw-record' in packet_bytes(match[1]).rsplit(b'/', 1)[-1]:
                pids.add(int(trace.suffix[1:]))
    return pids


def tone(path):
    # Three bands and nonperiodic alignment with the 200 ms meter cadence.
    # Hard onsets exercise Kick, rather than mistaking steady bass for a beat.
    rate = 48000
    duration = 1.37
    samples = array.array('h', (int((0.93 if (n / rate) % .229 < .105 else .035) * sum(
        9800 * math.sin(2 * math.pi * frequency * n / rate)
        for frequency in (94, 984, 5200))) for n in range(int(rate * duration))))
    if sys.byteorder != 'little':
        samples.byteswap()
    with wave.open(str(path), 'wb') as wav:
        wav.setparams((1, 2, rate, 0, 'NONE', 'not compressed'))
        wav.writeframes(samples.tobytes() * 60)


def fold(d, label):
    # The fold caption has a varying +/- prefix and collapsed summary.
    def position():
        for bigger in (False, True):
            for line in F['read_ui'](d, label, enlarge=bigger):
                for word, following in zip(line, line[1:]):
                    if word['text'].lower().lstrip('+-') == 'shader':
                        tail = line[line.index(following):]
                        if any(w['text'].lower().strip('·.:') == 'audio' for w in tail[:2]):
                            return int(word['left']) + int(word['width']) // 2, int(word['top']) + int(word['height']) // 2
    point = until('rendered Shader & Audio fold', position)
    F['click'](d, *point)
    receipt(d, label, control='Shader & Audio', click=point)


def expanded_recipe_protocol(d):
    helper = d.args.package / 'libexec/validate-glsl'
    header = b'papertoy-live/2 384 216 rgba8 meter8\n'
    source = b'void mainImage(out vec4 c, in vec2 p) {c=vec4(p.x/iResolution.x,p.y/iResolution.y,.4,1.);}'
    exec_env = {**d.env, **F['renderer_env'](d)}
    for label, style, recipe, strength in [('prism-bloom', 5, 6, 65),
                                           ('bass-ripple', 6, 7, 65),
                                           ('kaleido-pulse', 5, 8, 60),
                                           ('film-grain', 5, 9, 55),
                                           ('radial-blur', 5, 10, 60),
                                           ('visual-prism', 7, 0, 70),
                                           ('visual-vortex', 8, 0, 70)]:
        params = struct.pack('>6B2H2B', 1, 100, 2, style, recipe, strength, 100, 100, 0, 0)
        with (d.logs / f'{label}-protocol.log').open('wb') as log, subprocess.Popen(
            [helper, '--preview-live-glsl', '--preview-test-beat', params.hex(), '--preview-meter'],
            env=exec_env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, bufsize=0,
        ) as proc:
            def read(size):
                result = bytearray()
                while len(result) < size:
                    left = deadline - time.monotonic()
                    require(left > 0 and select.select([proc.stdout], [], [], left)[0], f'{label}: timed out')
                    chunk = os.read(proc.stdout.fileno(), size - len(result))
                    require(chunk, f'{label}: ended before a complete frame')
                    result.extend(chunk)
                return bytes(result)

            try:
                deadline = time.monotonic() + 15
                proc.stdin.write(source)
                proc.stdin.close()
                require(read(len(header)) == header, f'{label}: incorrect preview protocol')
                meter = read(8)
                frame = read(384 * 216 * 4)
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
        require(meter[7] == 255 and max(meter[:7]) > 0 and set(frame[3::4]) == {255}, label)
        receipt(d, f'{label} accepted by the packaged renderer', params=params.hex(),
                meter=meter.hex(), frame_sha256=hashlib.sha256(frame).hexdigest())


def test(d, stack):
    F['start'](d, stack)
    expanded_recipe_protocol(d)
    A['private_audio'](d, stack, virtual_sources=True)
    stack.enter_context(d.process('graph', 'stdbuf', '-oL', 'pw-mon', '-N', '-a', '-p'))
    graph_log = d.logs / 'graph.log'
    until('private graph subscription', lambda: A['A'] in graph_log.read_text())
    extra = F['renderer_env'](d)
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    cli = d.args.package / 'bin/papertoy-desktop'
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    (library / 'Magenta.glsl').write_bytes((S['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes())
    saved = d.config / 'papertoy/launcher.toml'
    with d.process('settings', 'strace', '-ff', '-ttt', '-xx', '-s', '256', '-e', 'trace=read,write,execve',
                   '-o', d.logs / 'trace', cli, '--output', F['PEER'], extra=extra, service=False) as traced:
        window = F['window'](d)
        owner = window['pid']
        selector = f'[con_id={window["id"]}]'
        F['sway'](d, selector, 'resize set 1140 740, move position center')
        push(d, 'choose-magenta', 'Magenta')
        push(d, 'system-playback', 'System playback')
        push(d, 'apply', 'Apply wallpaper')
        A['linked'](d, A['A'] + ':monitor')
        S['status'](d, 'wallpaper-running', 'Confirmed Magenta')
        digest = hashlib.sha256(saved.read_bytes()).hexdigest()
        executable = d.args.renderer.with_name('.papertoy-wrapped')
        renderer, = [pid for pid in P['direct'](owner) if Path(f'/proc/{pid}/exe').resolve() == executable]
        trace = d.logs / f'trace.{renderer}'

        def stream():
            graph = {n['id']: n.get('info', {}).get('props', {}) for n in json.loads(d.run('pw-dump'))}
            node, = [p for p in graph.values() if p.get('media.class') == 'Stream/Input/Audio']
            return int(graph[int(node['client.id'])]['pipewire.sec.pid']), node['object.serial']

        def counts():
            return [m for m in records(trace) if m[1] == 'read(0' and m[3] in (6, 7, 8)]

        def wait_samples(previous):
            return until('new METER_SAMPLE requests', lambda: len([m for m in counts() if m[3] == 7]) > previous)

        def stopped(label, since, *, ack=True):
            until('METER_DISABLE after ' + label, lambda: any(m[3] == 8 for m in counts()[since:]))
            before = counts()
            require(before[-1][3] == 8, f'{label}: disable was not the last meter request')
            disable_id = before[-1][4]
            if ack:
                until('matching METER_ACK after ' + label, lambda: any(
                    m[1:6] == ('write(1', 1, 0x87, disable_id, 0) for m in records(trace)))
            time.sleep(.65)
            require(counts() == before, f'{label}: meter sent a request after disable')
            receipt(d, 'meter stopped after ' + label, samples=sum(m[3] == 7 for m in before), disable=disable_id)

        def assert_same_stream(label):
            require(stream() == baseline and recorder_execs(d.logs) == {baseline[0]},
                    f'{label}: recorder or stream changed: {stream()}, {recorder_execs(d.logs)}')
            receipt(d, label, recorder=baseline[0], stream_serial=baseline[1], additional_recorders=0)

        baseline = stream()
        require(baseline[0] in P['direct'](renderer), 'not the real renderer recorder')
        # The packaged desktop opts in to clock negotiation, even without a
        # clock receiver. Legacy READY forms are covered by the wire tests.
        ready = until('renderer READY_CAPS', lambda: next(
            (m for m in records(trace) if m[1:5] == ('write(1', 1, 0x8a, 0)), None))
        require(ready[5] == len(ready[6]) == 4, f'invalid READY_CAPS payload: {ready}')
        caps, = struct.unpack('<I', bytes(ready[6]))
        require(caps & 0x02, f'no meter capability in READY_CAPS: {caps:#x}')
        receipt(d, 'negotiated live meter', opcode=ready[3], capabilities=caps, payload=bytes(ready[6]).hex())
        receipt(d, 'packaged renderer', package=str(d.args.package), controller=os.readlink(f'/proc/{owner}/exe'),
                renderer=renderer, renderer_executable=str(executable),
                renderer_sha256=hashlib.sha256(executable.read_bytes()).hexdigest())
        time.sleep(.45)
        require(not counts(), 'meter sent requests without opt-in')
        assert_same_stream('default off')

        def ui_colors():
            rect = F['window'](d, owner)['rect']
            w, h, pixels, ppm = F['frame'](d, F['TARGET'])
            x0, x1 = max(0, rect['x']), min(w, rect['x'] + rect['width'])
            y0, y1 = max(0, rect['y']), min(h, rect['y'] + rect['height'])
            crop = b''.join(pixels[3 * (y * w + x0):3 * (y * w + x1)] for y in range(y0, y1))
            counts = {name: sum(m.start() % 3 == 0 for m in re.finditer(re.escape(bytes(rgb)), crop))
                      for name, rgb in COLORS.items()}
            return counts, ppm

        require(not any(value >= 6 for value in ui_colors()[0].values()), 'meter appeared before opt-in')

        wav = d.root / 'meter-tone.wav'
        tone(wav)
        with d.process('tone', 'pw-play', '--target', A['A'], wav, service=False) as player:
            push(d, 'opt-in', 'Live desktop meter')
            wait_samples(0)
            observed = {}

            def bars():
                require(player.poll() is None, 'tone stopped before the meter response')
                fills, ppm = ui_colors()
                for label, hits in fills.items():
                    if label not in observed and hits >= 6:
                        observed[label] = hits
                        (d.logs / (label.lower() + '-response.ppm')).write_bytes(ppm)
                return len(observed) == len(COLORS)

            until('all four visibly filled meter bars', bars, timeout=14)
            data = [m[6] for m in records(trace) if m[3] == 0x88 and m[5] == 8]
            require(data and all(max(frame[index] for frame in data) for index in range(1, 5)),
                    f'missing nonzero real tone payload: {data}')
            receipt(d, 'real tone painted all four bars', pixels=observed, sample_count=len(data),
                    payload_peaks=[max(frame[i] for frame in data) for i in range(1, 5)])
            assert_same_stream('during meter')
            until('several samples for cadence check', lambda: sum(m[3] == 7 for m in counts()) >= 5)
            samples = [m[0] for m in counts() if m[3] == 7]
            gaps = [round(b - a, 3) for a, b in zip(samples, samples[1:])]
            require(all(.17 <= gap <= .32 for gap in gaps), f'not a 5 Hz pull cadence: {gaps}')
            receipt(d, '5 Hz cadence', gaps_seconds=gaps)

            before = len(counts())
            push(d, 'visit-app-settings', 'App Settings')
            stopped('App Settings tab', before)
            assert_same_stream('in App Settings')
            samples = sum(m[3] == 7 for m in counts())
            push(d, 'visit-experimental', 'Experimental')
            wait_samples(samples)
            before = len(counts())
            push(d, 'experimental-opt-out', 'Live desktop meter')
            stopped('Experimental toggle off', before)
            before = len(counts())
            # Navigate from the right-hand settings page; meter demand must
            # stay off until the inline copy of the same toggle is enabled.
            push(d, 'return-to-wallpaper', 'Wallpaper')
            time.sleep(.65)
            require(len(counts()) == before, 'Wallpaper did not retain Experimental opt-out')
            samples = sum(m[3] == 7 for m in counts())
            push(d, 'inline-opt-in-again', 'Live desktop meter')
            wait_samples(samples)
            assert_same_stream('after switching meter tabs')

            before = len(counts())
            push(d, 'opt-out', 'Live desktop meter')
            stopped('toggle off', before)
            assert_same_stream('after toggle off')
            samples = sum(m[3] == 7 for m in counts())
            push(d, 'opt-back-in', 'Live desktop meter')
            wait_samples(samples)
            before = len(counts())
            fold(d, 'collapse-audio')
            stopped('fold collapse', before)
            assert_same_stream('after collapse')
            samples = sum(m[3] == 7 for m in counts())
            fold(d, 'expand-audio')
            wait_samples(samples)
            before = len(counts())
            S['press_hide'](d)
            until('Settings hidden', lambda: not F['toplevels'](d))
            stopped('Hide settings', before)
            assert_same_stream('while hidden')
            with d.process('reopen', cli, extra=extra, service=False) as reopen:
                require(reopen.wait(timeout=5) == 0, 'Settings reopen failed')
            F['window'](d, owner)
            samples = sum(m[3] == 7 for m in counts())
            wait_samples(samples)

            def pause_position():
                for mask, enlarge in ((False, False), (True, False), (False, True)):
                    for line in F['read_ui'](d, 'pause', mask, enlarge):
                        for a, b in zip(line, line[1:]):
                            if (a['text'].lower(), b['text'].lower()) == ('pause', 'wallpaper'):
                                return ((int(a['left']) + int(b['left']) + int(b['width'])) // 2,
                                        int(a['top']) + int(a['height']) // 2)

            point = until('rendered Pause wallpaper', pause_position)

            def between_pulls():
                packets = records(trace)
                requests = [m for m in packets if m[1] == 'read(0' and m[3] in (6, 7, 8)]
                if requests and requests[-1][3] == 7:
                    reply = next((m for m in reversed(packets) if m[3] == 0x88 and m[4] == requests[-1][4]), None)
                    if reply and time.time() - reply[0] < .045:
                        return len(requests)

            # OCR first, then click just after a complete reply so Pause
            # exercises the healthy pipe instead of interrupting a sample.
            before = until('idle between healthy meter pulls', between_pulls)
            F['click'](d, *point)
            receipt(d, 'pause', control='Pause wallpaper', click=point)
            until('paused renderer reaped', lambda: not live(renderer) and not live(baseline[0]))
            stopped('Pause', before, ack=False)
            require(hashlib.sha256(saved.read_bytes()).hexdigest() == digest, 'meter or Pause wrote the profile')

        # Fence the graph monitor before counting additions, including transient streams.
        fence = 'live-meter-event-fence'
        A['device'](d, fence, 'Sink', 1)
        until('graph event fence', lambda: fence in graph_log.read_text())
        additions = [e for e in graph_log.read_text().split('\n\n')
                     if 'added:' in e and 'media.class = "Stream/Input/Audio"' in e]
        require(len(additions) == 1 and recorder_execs(d.logs) == {baseline[0]},
                f'expected exactly one record stream and one recorder launch, got {len(additions)}, {recorder_execs(d.logs)}')
        all_records = records(trace)
        (d.logs / 'meter-wire.json').write_text(json.dumps(all_records, indent=2))
        receipt(d, 'continuous recorder audit', record_streams=len(additions), recorder_processes=1,
                additional_streams=0, additional_processes=0)
        push(d, 'quit', 'Quit Papertoy Desktop')
        require(traced.wait(timeout=8) == 0 and not live(owner), 'packaged Settings did not Quit cleanly')
    return [owner, renderer, baseline[0], traced.pid, *[p.pid for p in d.children.values()]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ('package', 'renderer', 'egl-vendor', 'vulkan-icd'):
        parser.add_argument('--' + option, type=lambda s: Path(s).resolve(strict=True),
                            required=option in ('package', 'renderer'))
    parser.add_argument('--evidence', type=Path, required=True)
    parser.set_defaults(with_tray=False)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='meter-') as tmp, contextlib.ExitStack() as stack:
        stack.callback(P['reap'])
        d = F['Desktop'](Path(tmp), evidence, args)
        pids = test(d, stack)
    F['SHARED']['checkpoint']()
    require(not any(map(live, pids)) and not Path(tmp).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: live desktop meter', stopped=pids, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
