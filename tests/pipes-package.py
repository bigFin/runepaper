#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Drive the packaged Settings and an independently built paperpipes on private Sway."""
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


def engine_children(owner, bin_):
    executables = {bin_, bin_.with_name(f'.{bin_.name}-wrapped')}
    for pid in package['direct'](owner):
        proc = Path('/proc', str(pid))
        with contextlib.suppress(FileNotFoundError, ProcessLookupError):
            exe = (proc / 'exe').resolve(strict=True)
            if exe in executables:
                args = (proc / 'cmdline').read_bytes().rstrip(b'\0').split(b'\0')
                yield pid, exe, list(map(os.fsdecode, args))


def headless_previews(owner, bin_):
    return [row for row in engine_children(owner, bin_)
            if {'--preview-live', '--export-still-png'}.intersection(row[2])]


def assert_active_preview(d, label, owner, bin_, active, superseded=()):
    rows = headless_previews(owner, bin_)
    require([row[0] for row in rows] == ([] if active is None else [active]),
            f'{label}: expected only preview {active}; found {rows}')
    stale = sorted(pid for pid in set(superseded) - {active} if Path('/proc', str(pid)).exists())
    require(not stale, f'{label}: superseded preview PIDs were not reaped: {stale}')
    receipt(d, label + ': preview ownership', active=active, superseded=sorted(set(superseded) - {active}))


def pipe_child(d, owner, flag='--status-fd'):

    def find():
        return next((row for row in engine_children(owner, d.args.pipes) if flag in row[2]), None)
    return find


def preview_animation(d, label):
    rect = F['window'](d)['rect']
    # Read only the shader surface, not the cursor, emblem, or scrolling text.
    x, y, width, height = rect['x'] + 359, rect['y'] + 135, 150, 70
    previous = None
    def changed():
        nonlocal previous
        stride, _, data, ppm = F['frame'](d, F['TARGET'])
        rgb = b''.join(data[(r*stride+x)*3:(r*stride+x+width)*3] for r in range(y, y+height))
        if len(set(rgb)) <= 20:
            return
        if previous is not None and sum(a != b for a, b in zip(previous, rgb)) > 100:
            (d.logs / f'{label}.ppm').write_bytes(ppm)
            return [hashlib.sha256(frame).hexdigest() for frame in (previous, rgb)]
        previous = rgb
    receipt(d, label, frames=until('two different frames inside Settings preview', changed), crop=[x,y,width,height])


def type_field_below(d, label, words, value):
    def locate():
        for line in F['read_ui'](d, label, enlarge=True):
            for i, word in enumerate(line):
                if ' '.join(w['text'] for w in line[i:]).casefold().startswith(words.casefold()):
                    return int(word['left']) + 12, int(word['top']) + 25
    x, y = until(f'visible field label {words}', locate)
    F['click'](d, x, y)
    d.run('wtype', '-M', 'ctrl', '-k', 'a', '-m', 'ctrl', '-s', '150', '-d', '100', value)
    receipt(d, label, value=value, click=[x,y])


def legacy_preview(d, cli, extra, bare):
    old = d.args.older_pipes or d.args.pipes
    stub = d.root / 'older-pipes-cli'
    marker = d.root / 'old-live-rejected'
    if d.args.older_pipes:
        renderer = old
    else:
        stub.write_text(f'#!{sys.executable}\nimport os, pathlib, sys\n'
                        'if "--preview-live" in sys.argv:\n'
                        f'    pathlib.Path({str(marker)!r}).touch()\n'
                        '    sys.exit(2)\n'
                        f'os.execv({str(old)!r}, [{str(old)!r}, *sys.argv[1:]])\n')
        stub.chmod(0o700)
        renderer = stub
    profile = d.root / 'older-pipes-profile'
    with d.process('older-pipes-settings', cli, '--pipes-renderer', renderer, '--profile-dir', profile,
                   extra=extra, service=False) as owner:
        F['window'](d, owner.pid)
        push(d, 'select-pipes-for-older-cli', '3D Pipes')
        S['status'](d, 'older-pipes-fallback-ready', 'Preview ready')
        require((d.args.older_pipes or marker.exists()) and not (profile / 'launcher.toml').exists(),
                'legacy fallback wrote a profile or bypassed the legacy renderer')
        receipt(d, 'legacy Pipes PNG fallback', engine=str(old), controller=owner.pid)
        F['pixels'](d, 'older-pipes-preview-kept-wallpaper', F['PEER'], bare)
        push(d, 'quit-older-pipes', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=5) == 0, 'older Pipes fixture did not quit')
        return [owner.pid]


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


def quit_stalled_preview(d, cli, extra, mode):
    marker = d.root / f'stalled-{mode}.pid'
    rejected = d.root / f'rejected-live-for-{mode}'
    mock = d.root / f'stalled-{mode}-paperpipes'
    flag = '--export-still-png' if mode == 'png' else '--preview-live'
    partial = b'\x89PNG\r\n\x1a\n' if mode == 'png' else b'paperpipes-live/1 384 216 rgba8\n\x00\x00\x00\xff'
    mock.write_text(f'#!{sys.executable}\n'
                    'import os, signal, sys\n'
                    'from pathlib import Path\n'
                    f'if {mode!r} == "png" and "--preview-live" in sys.argv:\n'
                    f'    Path({str(rejected)!r}).touch()\n'
                    '    sys.exit(2)\n'
                    f'assert {flag!r} in sys.argv\n'
                    'assert "--status-fd" not in sys.argv\n'
                    'assert all(name not in os.environ for name in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"))\n'
                    f'os.write(1, {partial!r})\n'
                    'signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
                    f'Path({str(marker)!r}).write_text(str(os.getpid()))\n'
                    'signal.pause()\n')
    mock.chmod(0o700)
    with d.process(f'stalled-{mode}-settings', cli, '--pipes-renderer', mock,
                   '--profile-dir', d.root / f'stalled-{mode}-profile', extra=extra, service=False) as owner:
        F['window'](d, owner.pid)
        push(d, f'select-stalled-{mode}', '3D Pipes')
        def started():
            with contextlib.suppress(FileNotFoundError, ValueError):
                return int(marker.read_text())
        child = until('stalled preview (ignoring SIGTERM)', started)
        require(child in package['direct'](owner.pid) and F['live'](child), 'preview not owned by Settings')
        require(rejected.exists() == (mode == 'png'), 'wrong preview path exercised')
        push(d, f'quit-stalled-{mode}', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=5) == 0, 'Quit failed with a stalled preview')
        # Check before the fixture has a chance to kill/reap orphans.
        require(not Path('/proc', str(child)).exists(), 'Quit left an unreaped preview child')
        receipt(d, f'stalled {mode} preview reaped before fixture teardown', controller=owner.pid, child=child)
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
        preview = pipe_child(d, owner.pid, '--preview-live')
        def themed(theme):
            found = preview()
            if found and found[2][found[2].index('--theme') + 1] == theme:
                return found
        seen = set()
        def active_preview(label, match=preview):
            row = until(label, match)
            assert_active_preview(d, label, owner.pid, d.args.pipes, row[0], seen)
            seen.add(row[0])
            return row

        active_preview('Classic animated preview', lambda: themed('classic'))
        push(d, 'theme-everforest', 'Everforest')
        ever = active_preview('Everforest animated preview', lambda: themed('everforest'))
        preview_animation(d, 'everforest-live-preview')
        push(d, 'theme-copper', 'Copper')
        copper = active_preview('Copper animated preview', lambda: themed('copper'))
        push(d, 'joints-mixed', 'Mixed')
        type_field_below(d, 'pipes-speed', 'Speed', '1.5')
        type_field_below(d, 'pipes-count', 'Pipes (1', '4')
        type_field_below(d, 'pipes-seed', 'Seed', '7')
        def motion_preview():
            found = preview()
            if found and all(k in found[2] and found[2][found[2].index(k) + 1] == v for k, v in
                             [('--speed', '1.5'), ('--pipe-count', '4'), ('--seed', '7')]):
                return found
        motion = active_preview('live preview with all motion options', motion_preview)
        receipt(d, 'live preview motion options', pid=motion[0], argv=motion[2])
        preview_animation(d, 'copper-live-preview')
        assert_active_preview(d, 'before applying Pipes', owner.pid, d.args.pipes, motion[0], seen)
        require(not find_pipes() and not saved.exists(), 'preview started live playback or saved a profile')
        F['pixels'](d, 'still-did-not-start-wallpaper', F['PEER'], bare)

        def apply_pipes(label):
            push(d, label, 'Apply wallpaper')
            pid, exe, args = until('owned external paperpipes wallpaper', find_pipes)
            receipt(d, label + '-child', pid=pid, exe=str(exe), argv=args)
            require(args[args.index('--theme') + 1] == 'copper' and args[args.index('--joints') + 1] == 'mixed'
                    and args[args.index('--output') + 1] == F['PEER'] and '--export-still-png' not in args,
                    f'wrong live wallpaper flags: {args}')
            require(all(args[args.index(k)+1] == v for k, v in
                        [('--speed', '1.5'), ('--pipe-count', '4'), ('--seed', '7')]), str(args))
            animation(d, label + '-frames')
            S['status'](d, label + '-saved', 'Confirmed 3D Pipes')
            p = tomllib.loads(saved.read_text())
            e = p['last_confirmed']['engine']
            require(e['kind'] == 'pipes' and e['theme'] == 'copper' and e['joints'] == 'mixed', str(p))
            require((e['speed'], e['pipe_count'], e['seed']) == (1.5, 4, '7'), str(e))
            return pid

        first = apply_pipes('pipes-from-idle')
        stopped = [first, ever[0], copper[0], motion[0]]
        def reaped(label, child):
            until(f'reaped preview after {label}', lambda: not Path('/proc', str(child)).exists())
            assert_active_preview(d, label, owner.pid, d.args.pipes, None, seen)
            require(F['live'](first), f'{label} stopped the wallpaper')
            stopped.append(child)
            receipt(d, f'preview reaped after {label}', preview=child, wallpaper=first)

        active = active_preview('Pipes preview before Hide')[0]
        S['press_hide'](d)
        until('Settings hidden', lambda: not F['toplevels'](d))
        reaped('Hide', active)
        with d.process('reopen-pipes', cli, extra=extra, service=False) as reopen:
            require(reopen.wait(timeout=5) == 0, 'Settings reopen failed')
        F['window'](d, owner.pid)
        active = active_preview('Pipes preview before Pause')[0]
        before = saved.read_bytes()
        push(d, 'pause-pipes', 'Pause wallpaper')
        until('Pause reaped preview and wallpaper', lambda: all(not Path('/proc', str(p)).exists()
                                                                 for p in (active, first)))
        stopped.append(active)
        assert_active_preview(d, 'Pause', owner.pid, d.args.pipes, None, seen)
        require(saved.read_bytes() == before, 'Pause wrote profile')
        receipt(d, 'preview and wallpaper reaped after Pause', preview=active, wallpaper=first)
        push(d, 'resume-pipes', 'Resume wallpaper')
        first = until('Pipes wallpaper after Resume', find_pipes)[0]
        stopped.append(first)
        active = active_preview('Pipes preview after Resume')[0]
        push(d, 'app-settings-from-pipes', 'App Settings')
        reaped('switching to App Settings', active)
        push(d, 'quiet-pipes', 'Turn on Quiet mode')
        until('Quiet reaped Pipes wallpaper', lambda: not Path('/proc', str(first)).exists())
        push(d, 'return-to-pipes-in-quiet', 'Wallpaper')
        S['status'](d, 'quiet-no-pipes-preview', 'Automatic previews are stopped for Quiet mode')
        assert_active_preview(d, 'Quiet', owner.pid, d.args.pipes, None, seen)
        require(saved.read_bytes() == before, 'Quiet wrote profile')
        push(d, 'resume-pipes-from-quiet', 'Turn off Quiet mode & Resume')
        first = until('Pipes wallpaper after Quiet', find_pipes)[0]
        stopped.append(first)
        # Quiet intentionally requires a fresh preview choice after exit.
        push(d, 'restart-pipes-preview', 'Preview 3D Pipes')
        active = active_preview('Pipes preview after reopening')[0]
        push(d, 'switch-local', 'Local')
        reaped('switching to Local', active)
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
        active_preview('Pipes preview before Quit')
        require(not Path('/proc', str(paper)).exists() and first != second, 'GLSL child survived Pipes apply')
        raw = saved.read_bytes()
        push(d, 'quit-playing-pipes', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=6) == 0 and not Path('/proc', str(second)).exists(), 'Quit did not reap Pipes')
        assert_active_preview(d, 'Quit while playing Pipes', owner.pid, d.args.pipes, None, seen)
        F['pixels'](d, 'bare-after-quit', F['PEER'], bare)

    path_dir = d.root / 'optional-bin'
    path_dir.mkdir()
    (path_dir / 'paperpipes').symlink_to(d.args.pipes)
    without_pipes = {**extra, 'RUNEPAPER_PIPES_ENGINE': '', 'PATH': f"{path_dir}:{d.env['PATH']}"}
    with d.process('missing-pipes', cli, extra=without_pipes, service=False) as missing:
        F['window'](d, missing.pid)
        S['status'](d, 'saved-pipes-unavailable', 'external paperpipes executable')
        lines = F['read_ui'](d, 'source-switcher-without-pipes', enlarge=True)
        labels = [' '.join(word['text'].lower() for word in line) for line in lines]
        require(all('3d pipes' != line.strip() for line in labels), 'missing engine still offered as a source')
        require(saved.read_bytes() == raw, 'opening Settings without Pipes rewrote profile')
        push(d, 'quit-missing-pipes', 'Quit Papertoy Desktop')
        require(missing.wait(timeout=6) == 0, 'missing binary made Quit fail')
    return ([owner.pid, paper, second, missing.pid, *stopped, *seen]
            + legacy_preview(d, cli, extra, bare)
            + quit_stalled_preview(d, cli, extra, 'png')
            + quit_stalled_preview(d, cli, extra, 'live'))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'pipes', 'renderer', 'egl-vendor', 'vulkan-icd'):
        p.add_argument('--' + key, type=lambda value: Path(value).resolve(strict=True),
                       required=key in ('package', 'pipes', 'renderer'))
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--older-pipes', type=lambda value: Path(value).resolve(strict=True))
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
