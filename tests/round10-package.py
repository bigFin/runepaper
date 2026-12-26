#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Exercise Round 10 desktop controls with real engines in private Sway."""
import argparse
import contextlib
import ctypes
import json
from pathlib import Path
import runpy
import signal
import socket
import struct
import subprocess
import tempfile
import threading
import time
import tomllib

r9 = runpy.run_path(str(Path(__file__).with_name('round9-package.py')))
F, A, Desktop, drop, package, until, require, push, receipt = (
    r9[k] for k in ('F', 'A', 'Desktop', 'drop', 'package', 'until', 'require', 'push', 'receipt'))
r8 = r9['round8']
OSC, BEAT = 41921, 41920
MIC = 'Open Settings to explicitly confirm microphone capture.'
SLOTS = ['01-everforest-pulse.milk', '02-neon-vortex.milk', '03-solar-flare.milk', '04-jade-ribbons.milk']


def string(value):
    raw = value.encode() + b'\0'
    return raw + bytes(-len(raw) % 4)


def osc(address, tag='', arg=b''):
    return string('/runepaper/' + address) + string(',' + tag) + arg


def write(path, content):
    path.write_text(content)
    path.chmod(0o600)


def scenes(profile, entries):
    content = ''.join('[[scenes]]\n' + f'name = {json.dumps(name)}\n'
                      '[scenes.wallpaper]\npolicy = "legacy-named"\n'
                      '[scenes.wallpaper.snapshot]\n'
                      f'selected_output = "{F["PEER"]}"\n'
                      '[scenes.wallpaper.snapshot.render]\nfps_cap = 24\n'
                      '[scenes.wallpaper.snapshot.engine]\n'
                      + engine.replace('last_confirmed.engine', 'scenes.wallpaper.snapshot.engine')
                      for name, engine in entries)
    write(profile / 'scenes.toml', content)


def check_paths(argv, expected):
    require('--mashup' in argv and '--mashup-dir' not in argv and '--mashup-seed' not in argv, argv)
    paths = list(map(Path, argv[argv.index('--mashup') + 1].split(',')))
    require([p.name for p in paths] == expected and all(p.is_absolute() and p.is_file() for p in paths), paths)
    require('--deck-b-bundled' in argv and '--audio' not in argv, argv)


def mix_and_perform(d, extra):
    profile, saved = r8['seed'](d, 'dna', 'kind = "drop"\n[last_confirmed.engine.settings]\n'
                               'deck_b_bundled = "07-kaleido-lotus.milk"\n'
                               '[last_confirmed.engine.settings.preset]\nkind = "mashup-slots"\n' +
                               ''.join(f'{key} = "{value}"\n' for key, value in
                                       zip(('motion', 'overlays', 'warp', 'comp'), SLOTS)))
    write(profile / 'performance.toml', 'osc_enabled = true\n')
    scenes(profile, [('Mic Case', 'kind = "drop"\n[last_confirmed.engine.settings]\naudio = "microphone"\n')])
    with d.process('round10-dna', *r8['launch_args'](d, profile), extra=extra, service=False) as owner:
        drop['settings_window'](d, owner)
        r9['ready'](d)
        preview, _, preview_args = r8['child'](d, owner, d.args.drop, '--preview-live')
        check_paths(preview_args, SLOTS)
        r8['by_label'](d, 'lock-dna-warp', 'Lock Warp')
        r8['by_label'](d, 'roll-dna-unlocked', 'Roll Unlocked')
        def rolled_preview():
            row = drop['child_of'](owner.pid, d.args.drop, '--preview-live')
            if row and row[0] != preview:
                return row
        rolled_pid, _, rolled_args = until('new preview after rolling DNA', rolled_preview)
        rolled = [Path(src).name for src in rolled_args[rolled_args.index('--mashup') + 1].split(',')]
        require(len(rolled) == 4 and all((a == b) == (i == 2) for i, (a, b) in enumerate(zip(rolled, SLOTS))), rolled)
        check_paths(rolled_args, rolled)
        push(d, 'apply-four-way-dna', 'Apply wallpaper')
        pid, exe, argv = r8['child'](d, owner, d.args.drop, '--status-fd')
        check_paths(argv, rolled)
        until('DNA confirmation', lambda: tomllib.loads(saved.read_text())['revision'] == 2)
        for extension, folder in [('milk', 'mashups'), ('milk2', 'double-presets')]:
            r8['by_label'](d, f'export-dna-{extension}', f'Export .{extension}')
            output, = until(f'complete DNA .{extension}', lambda: list((profile / folder).glob(f'*.{extension}')))
            data = output.read_bytes()
            require(len(data) > 100, str(output))
            (d.logs / f'export-dna.{extension}').write_bytes(data)
            offline = {**d.env, **extra, 'PIPEWIRE_RUNTIME_DIR': '/dev/null'}
            offline.pop('WAYLAND_DISPLAY', None)
            out = d.logs / f'read-dna-{extension}.png'
            subprocess.run([d.args.drop, '--milk2' if extension == 'milk2' else '--preset', output,
                            '--export-still-png', out, '--width', '64', '--height', '48', '--test-beat'],
                           env=offline, stdin=subprocess.DEVNULL, check=True, timeout=12)
            require(out.read_bytes().startswith(b'\x89PNG\r\n\x1a\n'), 'PaperDrop did not reopen export')
        receipt(d, 'PASS: live DNA launch, silent preview and both exports reopen', pid=pid, executable=str(exe), argv=argv)

        before = saved.read_bytes()
        addr = ('127.0.0.1', OSC)
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as wire:
            def command(packet, message):
                wire.sendto(packet, addr)
                return until(message, lambda: message in r9['status'](d)['performance_status'])

            command(osc('drop/weight', 'f', struct.pack('>f', .75)), 'Performance controls updated')
            wire.sendto(osc('pause') + bytes(4), addr)
            wire.sendto(osc('drop/bloom', 'f', struct.pack('>f', float('nan'))), addr)
            wire.sendto(osc('pause') + bytes(4096), addr)
            time.sleep(.15)
            require(r9['status'](d)['running'], 'malformed or oversized OSC paused wallpaper')
            command(osc('drop/color_roll', 'i', struct.pack('>i', 42)), 'Randomized live color')
            started = time.monotonic()
            for i in range(18_000):
                wire.sendto(osc('drop/bloom', 'f', struct.pack('>f', (i % 256) / 255)), addr)
                wire.sendto(osc('drop/kaleido', 'i', struct.pack('>i', i % 7)), addr)
            flood_s = time.monotonic() - started
            # Allow a bounded number of queued datagrams to drain before the pad.
            time.sleep(.4)
            wire.sendto(osc('drop/color_undo'), addr)
            # A final coalesced knob update can legitimately replace the pad's
            # status before the next IPC poll. Require the real engine ACK in
            # the owner's log, then use IPC to verify subsequent responsiveness.
            owner_log = d.logs / 'round10-dna.log'
            until('PaperDrop acknowledged color undo after the flood',
                  lambda: 'Undid the last live color' in owner_log.read_text())
            last_log_size, unchanged_since = -1, time.monotonic()

            def drained():
                nonlocal last_log_size, unchanged_since
                size = owner_log.stat().st_size
                if size != last_log_size:
                    last_log_size, unchanged_since = size, time.monotonic()
                return time.monotonic() - unchanged_since >= .5 and r9['status'](d)['ready']

            until('coalesced knob traffic drained and IPC is ready', drained)
            command(osc('scene', 's', string('Mic Case')), MIC)
            require(r8['child'](d, owner, d.args.drop, '--status-fd')[0] == pid and saved.read_bytes() == before,
                    'performance input restarted the renderer or rewrote its profile')
            command(osc('pause'), 'Paused')
            require(not F['live'](pid), 'OSC Pause did not reap PaperDrop')
            r9['quiet'](profile, 'on\n')
            until('Quiet is on', lambda: r9['status'](d)['quiet'] == 'on')
            command(osc('resume'), 'Quiet mode is on')
            require(not r9['status'](d)['running'], 'OSC Resume bypassed Quiet')
            r9['quiet'](profile, 'bad contents\n')
            until('Quiet is unavailable', lambda: r9['status'](d)['quiet'] == 'unavailable')
            command(osc('resume'), 'Quiet mode is unavailable')
            require(not r9['status'](d)['running'], 'OSC Resume bypassed unavailable Quiet')
            receipt(d, 'PASS: OSC knob, pad, flood recovery, and Quiet/mic refusal', flood_packets=36_000, send_seconds=flood_s)
        r8['quit_app'](d, owner, 'quit-round10-drop', pid, preview, rolled_pid)
    return [owner.pid, pid, preview, rolled_pid]


def shader(title, color, mode='off'):
    glsl = f'void mainImage(out vec4 c,in vec2 p){{c=vec4({color},1.);}}'
    return ('kind = "paper-toy"\nbrightness = 100\n[last_confirmed.engine.content]\nkind = "glsl"\n'
            f'shader_path = "/missing/{title}.glsl"\nshader_source = {json.dumps(glsl)}\n'
            f'[last_confirmed.engine.audio]\nmode = "{mode}"\nrecipe = "shader-only"\ncontrols = {{}}\n'
            f'[last_confirmed.engine.audio.beat_clock]\nenabled = true\nport = {BEAT}\n')


def auto_scene(d, extra, mic=False):
    profile, saved = r8['seed'](d, f'auto-{mic}', shader('baseline', '0.,0.,1.'))
    write(profile / 'performance.toml', f'auto_scene_active = "{"Mic" if mic else "Active"}"\n'
          'auto_scene_idle = "Calm"\nauto_scene_cooldown_secs = 2\n')
    scenes(profile, [('Active', shader('active', '0.,1.,0.')), ('Calm', shader('calm', '1.,0.,0.')),
                     ('Mic', shader('mic', '1.,1.,0.', 'microphone'))])
    transport, stop = threading.Event(), threading.Event()
    transport.set()

    def sender():
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as wire:
            started, beat = time.monotonic(), 64.
            while not stop.wait(.04):
                playing = transport.is_set()
                if playing:
                    beat = 64. + (time.monotonic() - started) * 2
                wire.sendto(f'PAPERBEAT/1 120 {beat:.5f} 4 {int(playing)} 0 round10'.encode(),
                            ('127.0.0.1', BEAT))

    with d.process(f'round10-auto-{mic}', *r8['launch_args'](d, profile), extra=extra, service=False) as owner:
        drop['settings_window'](d, owner)
        r9['ready'](d)
        r9['ctl'](d, 'resume')
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            probe.bind(('127.0.0.1', OSC))
        seq = threading.Thread(target=sender)
        seq.start()
        try:
            def scene(name):
                return r9['status'](d)['monitors'][F['PEER']]['scene'] == name

            if mic:
                original = saved.read_bytes()
                until('Auto-Scene refuses a new mic stream', lambda: MIC in r9['status'](d)['performance_status'], timeout=18)
                require(saved.read_bytes() == original and not scene('Mic'), 'Auto-Scene saved microphone scene')
                receipt(d, 'PASS: Auto-Scene mic refusal uses shared policy')
            else:
                until('active scene', lambda: scene('Active'), timeout=20)
                original = saved.read_bytes()
                transport.clear()
                time.sleep(1)
                require(saved.read_bytes() == original, 'idle rule ignored its cooldown')
                until('calm scene', lambda: scene('Calm'), timeout=20)
                stopped = saved.read_bytes()
                time.sleep(2.5)
                require(saved.read_bytes() == stopped, 'idle rule fired more than once')
                r9['quiet'](profile, 'on\n')
                until('Quiet is on', lambda: r9['status'](d)['quiet'] == 'on')
                transport.set()
                time.sleep(2.5)
                require(not r9['status'](d)['running'] and saved.read_bytes() == stopped, 'Auto-Scene woke Quiet wallpaper')
                r9['quiet'](profile, 'bad contents\n')
                until('Quiet is unavailable', lambda: r9['status'](d)['quiet'] == 'unavailable')
                time.sleep(1)
                require(not r9['status'](d)['running'] and saved.read_bytes() == stopped, 'Auto-Scene woke unavailable Quiet wallpaper')
                receipt(d, 'PASS: Auto-Scene active, cooldown, idle, no repeats and both Quiet refusals')
        finally:
            stop.set()
            seq.join(timeout=2)
        r8['quit_app'](d, owner, f'quit-auto-{mic}')
    return [owner.pid]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'drop', 'pipes', 'renderer', 'egl-vendor', 'vulkan-icd'):
        parser.add_argument('--' + key, type=lambda value: Path(value).resolve(strict=True),
                            required=key in ('package', 'drop', 'pipes', 'renderer'))
    parser.add_argument('--evidence', required=True, type=Path)
    parser.add_argument('--only', choices=('dna', 'auto', 'mic'))
    args = parser.parse_args()
    args.with_tray = False
    require([name for _, name in socket.if_nameindex()] == ['lo'], 'Run in a private loopback-only network namespace')
    args.evidence = args.evidence.resolve()
    args.evidence.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    pids = []
    with tempfile.TemporaryDirectory(prefix='pp-round10-') as root, contextlib.ExitStack() as stack:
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
        with A['watch'](d, 'round10-audio-privacy', silent=True):
            if args.only in (None, 'dna'):
                pids += mix_and_perform(d, extra)
            if args.only in (None, 'auto'):
                pids += auto_scene(d, extra)
            if args.only in (None, 'mic'):
                pids += auto_scene(d, extra, mic=True)
        pids += [p.pid for p in d.children.values()]
    F['SHARED']['checkpoint']()
    require(not Path(root).exists() and not any(F['live'](pid) for pid in pids), 'fixture teardown incomplete')
    receipt(d, 'PASS: packaged Round 10 and clean teardown', pids=pids)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
