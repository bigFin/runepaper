#!/usr/bin/env python3
"""A v1/v2 protocol peer for the controller tests, not a graphics or audio fixture."""
import os
from pathlib import Path
import signal
import struct
import sys
import time

root = Path(__file__).parent
protocol = 2 if sys.argv[-2] == '--bundle' else 1
pid = os.getpid()
wire = struct.Struct('>2sBBQI')

if '--screensaver' in sys.argv:
    assert os.getenv('PAPERTOY_MANAGED') is None
    assert os.getenv('PAPERTOY_MANAGED_PARAMS') is None
    manual_pid_file = root / 'manual-pid'
    if manual_pid_file.exists():
        assert not Path('/proc', manual_pid_file.read_text()).exists(), 'overlapping manual screensavers'
    (root / 'manual-argv').write_text('\n'.join(sys.argv[1:-1]))
    (root / 'manual-source').write_bytes(Path(sys.argv[-1]).read_bytes())
    staged = root / 'manual-ready'
    staged.write_text(str(pid))
    staged.replace(manual_pid_file)
    while not (root / 'dismiss-manual').exists():
        time.sleep(0.005)
    sys.exit(0)

def send(op, request, body=b''):
    sys.stdout.buffer.write(wire.pack(b'PT', protocol, op, request, len(body)) + body)
    sys.stdout.buffer.flush()

def lose_output(_signum, _frame):
    send(0x95 if protocol == 2 else 0x96, 0)
    sys.exit(3)

signal.signal(signal.SIGUSR1, lose_output)

def gate(phase):
    if not (root / ('hold-' + phase)).exists():
        return
    (root / ('at-' + phase)).touch()
    while (root / ('hold-' + phase)).exists():
        time.sleep(0.005)

output = (sys.argv[sys.argv.index('--output') + 1] if '--output' in sys.argv else '_shared')
multi = (root / 'multi-monitor').exists()
previous = root / (f'pid-{output}' if multi else 'pid')
if previous.exists():
    assert not Path('/proc', previous.read_text()).exists(), 'overlapping renderer children'
previous.write_text(str(pid))
if multi and any(arg in sys.argv for arg in ('--audio-reactive', '--audio-capture')):
    capture = root / 'capture-owner-pid'
    if capture.exists():
        assert not Path('/proc', capture.read_text()).exists(), 'overlapping audio capture owners'
    capture.write_text(str(pid))
shader = Path(sys.argv[-1])
assert os.getenv('PAPERTOY_MANAGED') == '1'
assert os.getenv('PAPERTOY_MANAGED_PARAMS') == '1'
assert shader.parent == root and shader.suffix == ('.ptbundle' if protocol == 2 else '.glsl')
(root / 'argv').write_text('\n'.join(sys.argv[1:-1]))
(root / 'source').write_bytes(shader.read_bytes())
if multi and (root / f'fail-start-{output}').exists():
    sys.exit(4)
if (root / 'absent').exists():
    send(0x95, 0)
    sys.exit(3)
gate('ready')
recorder = None
if '--audio-capture' in sys.argv and (root / 'mock-recorder').exists():
    import subprocess
    recorder = subprocess.Popen([sys.executable, '-c', 'import sys; sys.stdin.read()'],
                                stdin=subprocess.PIPE)
    (root / 'recorder-pid').write_text(str(recorder.pid))
params = (root / 'params').exists()
meter = (root / 'meter').exists() and '--audio-reactive' in sys.argv and '--audio-capture' not in sys.argv
params = params or meter
send(0x86 if meter else 0x84 if params else 0x80, 0)
pending = None
last_id = 0
meter_on = False
last_meter = 0
while header := sys.stdin.buffer.read(wire.size):
    magic, version, op, request, size = wire.unpack(header)
    assert (magic, version) == (b'PT', protocol)
    body = sys.stdin.buffer.read(size)
    assert len(body) == size
    if multi:
        with (root / f'operations-{output}').open('a') as f:
            print(pid, op, request, file=f)
    if meter:
        with (root / 'meter-operations').open('a') as f:
            print(op, request, file=f)
    if op in (6, 7, 8):
        assert meter and not body and request > last_meter and pending is None
        last_meter = request
        if op == 6 or op == 8:
            meter_on = op == 6
            if op == 6 or not (root / 'meter-no-disable-ack').exists():
                send(0x87, request)
        else:
            assert meter_on
            gate('meter-sample')
            if (root / 'meter-output-lost').exists():
                time.sleep(0.055)
                send(0x95 if protocol == 2 else 0x96, 0)
                time.sleep(0.150)
                sys.exit(3)
            if (root / 'meter-unavailable').exists():
                send(0x89, request)
            else:
                send(0x88, request, bytes([1, 96, 128, 160, 192, 0, 0, 255]))
        continue
    if op in (1, 4, 5):
        assert pending is None and request > last_id
        last_id = request
    if op in (4, 5):
        assert params and (size == 12 if op == 4 else size > 12)
        (root / 'trial-params').write_bytes(body[:12])
        body = body[12:]
        if (root / 'invalid-params').exists():
            send(0x97, request)
            continue
        if (root / 'param-limit').exists():
            send(0x98, request)
            continue
    if op == 4:
        pending = request
        gate('prepared')
        send(0x85, request)
    elif op in (1, 5):
        assert body
        (root / 'apply-source').write_bytes(body)
        if body == b'lose':
            send(0x95 if protocol == 2 else 0x96, 0)
            sys.exit(3)
        if protocol == 2 and (root / 'limit').exists():
            send(0x96, request)
        elif body == b'reject':
            send(0x90, request)
        else:
            pending = request
            gate('swapped')
            send(0x81, request)
    elif op in (2, 3):
        assert not body and request == pending
        pending = None
        (root / ('finalized' if op == 2 else 'rolled-back')).touch()
        if op == 2 and (root / 'lose-finalize-reply').exists():
            sys.exit(4)
        if op == 2:
            gate('finalized')
        send(0x80 + op, request)
    else:
        raise ValueError(op)
if recorder:
    recorder.stdin.close()
    recorder.wait()
