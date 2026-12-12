# SPDX-License-Identifier: GPL-3.0-only
"""Drive packaged Settings, native wallpaper and idle overlay on private Sway."""
import argparse
import contextlib
import json
from pathlib import Path
import runpy
import signal
import tempfile
import tomllib

package = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F, A = package['F'], package['A']
until, require, push = F['until'], F['require'], F['push']


def child(owner, exe, flag):
    def find():
        for pid in package['direct'](owner):
            proc = Path('/proc', str(pid))
            if (proc / 'exe').resolve() == exe:
                argv = (proc / 'cmdline').read_bytes().split(b'\0')
                if flag in argv:
                    print(pid, argv, flush=True)
                    return pid
    return until(f'owned {flag!r} child', find)


def frame(d, label):
    def rendered():
        _, _, data, ppm = F['frame'](d, F['PEER'])
        if len(set(data)) > 32 and max(data) > 80:
            (d.logs / (label + '.ppm')).write_bytes(ppm)
            return data
    return until('nonblack ' + label, rendered)


def test(d, stack):
    F['start'](d, stack)
    conf = d.config / 'pipewire/pipewire.conf.d/99-synthetic.conf'
    conf.parent.mkdir(parents=True)
    conf.write_text('context.spa-libs = { audiotestsrc = audiotestsrc/libspa-audiotestsrc }')
    A['private_audio'](d, stack)
    extra = F['renderer_env'](d)
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    profile = d.config / 'papertoy'
    saved = profile / 'launcher.toml'
    exe = d.args.pipes / 'bin/.runepaper-pipes-wrapped'
    launcher = d.args.package / 'bin'
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    (library / 'Magenta.glsl').write_bytes((package['S']['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes())
    monitor = A['A'] + ':monitor'
    with A['watch'](d, 'native', silent=True):
        owner = stack.enter_context(d.process('settings', launcher / 'papertoy-desktop',
                                    '--output', F['PEER'], extra=extra, service=False))
        F['window'](d, owner.pid)
        push(d, 'choose-native', '3D Pipes Native Engine')
        push(d, 'select-overlay', 'Use as screensaver')
        until('saved selection', lambda: (profile / 'screensaver.glsl').exists())
        push(d, 'still', 'Export lock-screen still')
        png = profile / 'lock-screen.png'
        until('still export', png.exists, timeout=35)
        require(png.read_bytes().startswith(b'\x89PNG\r\n\x1a\n'), 'not PNG')
        push(d, 'apply', 'Apply wallpaper')
        pid = child(owner.pid, exe, b'--status-fd')
        until('confirmed profile', saved.exists)
        data = tomllib.loads(saved.read_text())
        require(data['version'] == 2 and data['last_confirmed']['engine']['kind'] == 'pipes', str(data))
        before = frame(d, 'wallpaper')
        until('animating', lambda: frame(d, 'next') != before)
        push(d, 'pause', 'Pause wallpaper')
        until('wallpaper reaped', lambda: not Path('/proc', str(pid)).exists())
        with d.process('overlay', launcher / 'papertoy-screensaver', '--profile-dir', profile,
                       '--fallback', d.root / 'unused', '--output', F['PEER'],
                       extra=extra, service=False) as overlay:
            pid = child(overlay.pid, exe, b'--screensaver')
            frame(d, 'screensaver')
            overlay.terminate()
            require(overlay.wait(timeout=4) == 0, 'overlay teardown failed')
            require(not Path('/proc', str(pid)).exists(), 'overlay not reaped')
        push(d, 'resume', 'Resume wallpaper')
        pid = child(owner.pid, exe, b'--status-fd')
        frame(d, 'resumed')
        require(tomllib.loads(saved.read_text()) == data, 'resume rewrote profile')
        push(d, 'shader', 'Magenta')
        push(d, 'settings-tab', 'Settings')
        push(d, 'audio', 'System playback')
    with A['watch'](d, 'paper-to-native', [monitor]):
        push(d, 'playback', 'Apply wallpaper')
        A['linked'](d, monitor)
        F['pixels'](d, 'paper', F['PEER'], F['COLORS']['Magenta'])
        require(not Path('/proc', str(pid)).exists(), 'Pipes not reaped')
        paper = child(owner.pid, d.args.renderer.with_name('.papertoy-wrapped'), b'--audio-reactive')
        push(d, 'library', 'Library')
        push(d, 'back', '3D Pipes Native Engine')
        push(d, 'replace-audio', 'Apply wallpaper')
        pid = child(owner.pid, exe, b'--status-fd')
        until('PaperToy reaped', lambda: not Path('/proc', str(paper)).exists())
        until('no record stream', lambda: not any(n.get('info', {}).get('props', {}).get('media.class')
              == 'Stream/Input/Audio' for n in json.loads(d.run('pw-dump'))))
    with A['watch'](d, 'silent-again', silent=True):
        frame(d, 'silent-again')
        require(tomllib.loads(saved.read_text())['revision'] == 3, 'missing handoff confirmation')
        push(d, 'quit', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=6) == 0 and not Path('/proc', str(pid)).exists(), 'quit failed')

        # Cold Settings must load a silent draft, even with saved audio defaults.
        cold = stack.enter_context(d.process('cold', launcher / 'papertoy-desktop',
                                             extra=extra, service=False))
        F['window'](d, cold.pid)
        package['S']['status'](d, 'restored', 'Use Apply wallpaper to start the saved wallpaper')
        push(d, 'cold-apply', 'Apply wallpaper')
        pid = child(cold.pid, exe, b'--status-fd')
        frame(d, 'cold-wallpaper')
        until('cold confirmation', lambda: tomllib.loads(saved.read_text())['revision'] == 4)

        def publish(name, state):
            staging = profile / '.switch'
            staging.touch(mode=0o600)
            staging.write_text(state + '\n')
            staging.replace(profile / name)

        overlay_args = [launcher / 'papertoy-screensaver', '--profile-dir', profile,
                        '--fallback', d.root / 'unused', '--output', F['PEER']]
        publish('screensaver-enabled', 'off')
        with d.process('disabled', *overlay_args, extra=extra, service=False) as disabled:
            require(disabled.wait(timeout=4) == 0, 'disabled launch did not skip')
        publish('screensaver-enabled', 'on')
        with d.process('quiet-overlay', *overlay_args, extra=extra, service=False) as overlay:
            overlay_pid = child(overlay.pid, exe, b'--screensaver')
            publish('quiet-mode', 'on')
            require(overlay.wait(timeout=4) == 0, 'Quiet did not stop overlay')
            until('Quiet reaped both engines', lambda: all(not Path('/proc', str(p)).exists()
                                                           for p in [pid, overlay_pid]))
        with d.process('quiet', *overlay_args, extra=extra, service=False) as quiet:
            require(quiet.wait(timeout=4) == 0, 'Quiet launch did not skip')
        push(d, 'cold-quit', 'Quit Papertoy Desktop')
        require(cold.wait(timeout=6) == 0, 'cold controller did not quit')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ['package', 'pipes', 'renderer', 'egl-vendor', 'vulkan-icd', 'evidence']:
        parser.add_argument('--' + key, type=Path, required=key in ('package', 'pipes', 'renderer', 'evidence'))
    args = parser.parse_args()
    args.with_tray = False
    args.evidence.mkdir(parents=True)
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    with tempfile.TemporaryDirectory(prefix='rp-') as root, contextlib.ExitStack() as stack:
        test(F['Desktop'](Path(root), args.evidence, args), stack)
    print('PASS: packaged native wallpaper and screensaver')


if __name__ == '__main__':
    main()
