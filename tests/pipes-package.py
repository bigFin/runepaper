#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Drive the packaged Settings and an independently built paper-pipes on private Sway."""
import argparse
import contextlib
import ctypes
import hashlib
import os
from pathlib import Path
import runpy
import signal
import struct
import subprocess
import sys
import tempfile
import tomllib

package = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F, S = package['F'], package['S']
until, require, push, receipt = (F[k] for k in ('until', 'require', 'push', 'receipt'))


def pipe_child(d, owner):
    bin_ = d.args.pipes
    executables = {bin_, bin_.with_name(f'.{bin_.name}-wrapped')}

    def find():
        for pid in package['direct'](owner):
            proc = Path('/proc', str(pid))
            with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                exe = (proc / 'exe').resolve(strict=True)
                args = (proc / 'cmdline').read_bytes().rstrip(b'\0').split(b'\0')
                if exe in executables and b'--status-fd' in args:
                    return pid, exe, list(map(os.fsdecode, args))
    return find


def animation(d, label):
    last = None

    def changed():
        nonlocal last
        _, _, pixels, ppm = F['frame'](d, F['PEER'])
        if len(set(pixels)) > 32 and max(pixels) > 80:
            digest = hashlib.sha256(pixels).hexdigest()
            if last is None:
                last = digest
            elif last != digest:
                (d.logs / (label + '.ppm')).write_bytes(ppm)
                return [last, digest]
    receipt(d, label, output=F['PEER'], frames=until('two different Pipes frames', changed))


def quit_stalled_preview(d, cli, extra):
    marker = d.root / 'stalled-preview.pid'
    mock = d.root / 'stalled-paper-pipes'
    mock.write_text(f'#!{sys.executable}\n'
                    'import os, signal, sys\n'
                    'from pathlib import Path\n'
                    'assert "--export-still-png" in sys.argv and "--status-fd" not in sys.argv\n'
                    'signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
                    f'Path({str(marker)!r}).write_text(str(os.getpid()))\n'
                    'signal.pause()\n')
    mock.chmod(0o700)
    with d.process('stalled-preview-settings', cli, '--pipes-renderer', mock,
                   '--profile-dir', d.root / 'stalled-profile', extra=extra, service=False) as owner:
        F['window'](d, owner.pid)
        push(d, 'select-stalled-preview', '3D Pipes')
        def started():
            with contextlib.suppress(FileNotFoundError, ValueError):
                return int(marker.read_text())
        child = until('stalled preview (ignoring SIGTERM)', started)
        require(child in package['direct'](owner.pid), 'preview not owned by Settings')
        push(d, 'quit-stalled-preview', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=5) == 0, 'Quit failed with a stalled preview')
        # Check before the fixture has a chance to kill/reap orphans.
        require(not Path('/proc', str(child)).exists(), 'Quit left an unreaped preview child')
        receipt(d, 'stalled preview reaped before Quit finished', controller=owner.pid, child=child)
        return [owner.pid, child]


def test(d, stack):
    F['start'](d, stack)
    extra = F['renderer_env'](d)
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    cli = d.args.package / 'bin/papertoy-desktop'
    saved = d.config / 'papertoy/launcher.toml'
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    (library / 'Magenta.glsl').write_bytes((S['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes())
    bare = F['pixels'](d, 'bare', F['PEER'])
    still_env = {**d.env, **extra}
    still_env.pop('WAYLAND_DISPLAY')
    still = subprocess.run([d.args.pipes, '--theme', 'jade', '--joints', 'mixed', '--seed', '7',
                            '--freeze-at', '120', '--export-still-png', '384', '216'],
                           stdin=subprocess.DEVNULL, capture_output=True, env=still_env,
                           check=True, timeout=8).stdout
    require(still[:8] == b'\x89PNG\r\n\x1a\n' and struct.unpack('>II', still[16:24]) == (384, 216),
            'external still was not a 384x216 PNG')
    (d.logs / 'external-preview.png').write_bytes(still)

    with d.process('settings', cli, '--pipes-renderer', d.args.pipes,
                   '--output', F['PEER'], extra=extra, service=False) as owner:
        find_pipes = pipe_child(d, owner.pid)
        F['window'](d, owner.pid)
        push(d, 'select-pipes', '3D Pipes')
        push(d, 'theme-jade', 'Jade')
        push(d, 'joints-mixed', 'Mixed')
        S['status'](d, 'preview-ready', 'Preview ready')
        require(not find_pipes() and not saved.exists(), 'preview started live playback or saved a profile')
        F['pixels'](d, 'still-did-not-start-wallpaper', F['PEER'], bare)

        def apply_pipes(label):
            push(d, label, 'Apply wallpaper')
            pid, exe, args = until('owned external paper-pipes wallpaper', find_pipes)
            receipt(d, label + '-child', pid=pid, exe=str(exe), argv=args)
            require(args[args.index('--theme') + 1] == 'jade' and args[args.index('--joints') + 1] == 'mixed'
                    and args[args.index('--output') + 1] == F['PEER'] and '--export-still-png' not in args,
                    f'wrong live wallpaper flags: {args}')
            animation(d, label + '-frames')
            S['status'](d, label + '-saved', 'Confirmed 3D Pipes')
            p = tomllib.loads(saved.read_text())
            e = p['last_confirmed']['engine']
            require(e['kind'] == 'pipes' and e['theme'] == 'jade' and e['joints'] == 'mixed', str(p))
            return pid

        first = apply_pipes('pipes-from-idle')
        push(d, 'switch-local', 'Local')
        push(d, 'select-magenta', 'Magenta')
        push(d, 'apply-glsl', 'Apply wallpaper')
        F['pixels'](d, 'glsl-wallpaper', F['PEER'], F['COLORS']['Magenta'])
        S['status'](d, 'glsl-saved', 'Confirmed Magenta')
        require(not Path('/proc', str(first)).exists() and not find_pipes(), 'Pipes child survived GLSL apply')
        def paper_child():
            for pid in package['direct'](owner.pid):
                proc = Path('/proc', str(pid))
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    if (proc / 'exe').resolve(strict=True) in {d.args.renderer, d.args.renderer.with_name('.papertoy-wrapped')}:
                        return pid
        paper = until('owned GLSL wallpaper', paper_child)
        push(d, 'switch-pipes', '3D Pipes')
        second = apply_pipes('pipes-from-glsl')
        require(not Path('/proc', str(paper)).exists() and first != second, 'GLSL child survived Pipes apply')
        raw = saved.read_bytes()
        push(d, 'quit-playing-pipes', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=6) == 0 and not Path('/proc', str(second)).exists(), 'Quit did not reap Pipes')
        F['pixels'](d, 'bare-after-quit', F['PEER'], bare)

    path_dir = d.root / 'optional-bin'
    path_dir.mkdir()
    (path_dir / 'paper-pipes').symlink_to(d.args.pipes)
    without_pipes = {**extra, 'RUNEPAPER_PIPES_ENGINE': '', 'PATH': f"{path_dir}:{d.env['PATH']}"}
    with d.process('missing-pipes', cli, extra=without_pipes, service=False) as missing:
        F['window'](d, missing.pid)
        S['status'](d, 'saved-pipes-unavailable', 'external paper-pipes executable')
        lines = F['read_ui'](d, 'source-switcher-without-pipes', enlarge=True)
        labels = [' '.join(word['text'].lower() for word in line) for line in lines]
        require(all('3d pipes' != line.strip() for line in labels), 'missing engine still offered as a source')
        require(saved.read_bytes() == raw, 'opening Settings without Pipes rewrote profile')
        push(d, 'quit-missing-pipes', 'Quit Papertoy Desktop')
        require(missing.wait(timeout=6) == 0, 'missing binary made Quit fail')
    return [owner.pid, first, paper, second, missing.pid] + quit_stalled_preview(d, cli, extra)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'pipes', 'renderer', 'egl-vendor', 'vulkan-icd'):
        p.add_argument('--' + key, type=lambda value: Path(value).resolve(strict=True),
                       required=key in ('package', 'pipes', 'renderer'))
    p.add_argument('--evidence', type=Path, required=True)
    args = p.parse_args()
    args.with_tray = False
    logs = args.evidence.resolve()
    logs.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-pipes-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        d = F['Desktop'](Path(root), logs, args)
        stopped = test(d, stack) + [p.pid for p in d.children.values()]
    F['SHARED']['checkpoint']()
    require(not any(map(F['live'], stopped)) and not Path(root).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: external Pipes package', stopped=stopped, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
