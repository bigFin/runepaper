#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the packaged external updater UI on private headless Sway."""
import argparse
import contextlib
import csv
import ctypes
import json
import os
from pathlib import Path
import re
import runpy
import signal
import sys
import tempfile
import time

package = runpy.run_path(str(Path(__file__).with_name('desktop-package.py')))
F, S = package['F'], package['S']
until, require, receipt, push = (F[k] for k in ('until', 'require', 'receipt', 'push'))


def ui_words(d, label):
    for threshold, enlarge in ((False, True), (True, False), (False, False)):
        yield [word for line in F['read_ui'](d, label, threshold, enlarge) for word in line]


def header_control(d, label, text):
    def find():
        rect = F['window'](d)['rect']
        w, _, rgb, ppm = F['frame'](d, F['TARGET'])
        (d.logs / (label + '.ppm')).write_bytes(ppm)
        # Whole-window OCR can merge the two adjacent filled buttons. Isolate
        # the right end of the toolbar and turn the light glyphs into dark ink.
        right = rect['x'] + rect['width'] - 18
        x, y = right - 114, rect['y'] + 10
        width, height, scale = 114, 34, 4
        crop = [rgb[(r*w+x)*3+1:(r*w+right)*3+1:3] for r in range(y, y+height)]
        path = d.logs / (label + '.pgm')
        for cutoff in (150, 175, 115, 90):
            mask = bytes(0 if i >= cutoff else 255 for i in range(256))
            enlarged = [b''.join(bytes([v])*scale for v in row.translate(mask))*scale for row in crop]
            path.write_bytes(f'P5\n{width*scale} {height*scale}\n255\n'.encode() + b''.join(enlarged))
            tsv = d.run('tesseract', path, 'stdout', '-l', 'eng', '--psm', '7', 'tsv').decode()
            (d.logs / (label + '.tsv')).write_text(tsv)
            for word in csv.DictReader(tsv.splitlines(), delimiter='\t', quoting=csv.QUOTE_NONE):
                if re.sub(r'[^a-z]', '', word['text'].lower()) == text:
                    return (x + (int(word['left']) + int(word['width']) // 2) // scale,
                            y + (int(word['top']) + int(word['height']) // 2) // scale)
    point = until(f'visible header control: {text}', find)
    receipt(d, label, control=text, position=point)
    return point


def exercise(d, stack):
    F['start'](d, stack)
    d.env['LP_NUM_THREADS'] = '2'
    extra = F['renderer_env'](d)
    if d.args.vulkan_icd:
        extra['VK_DRIVER_FILES'] = str(d.args.vulkan_icd)
    launcher = d.args.package / 'bin/papertoy-desktop'
    require(f'--renderer {d.args.renderer} ' in launcher.read_text(),
            'fixture renderer must come from the tested package launcher')
    library = Path(d.env['XDG_DATA_HOME']) / 'papertoy/shaders'
    library.mkdir(parents=True)
    (library / 'Magenta.glsl').write_bytes((S['SPIKE'] / 'shaders/Magenta field.glsl').read_bytes())
    bin_dir = d.root / 'updater-bin'
    bin_dir.mkdir()
    mock = bin_dir / 'runepaper-update'
    journal = d.logs / 'updater.jsonl'
    mock.write_text(f'''#!{sys.executable}
import json, os, sys, time
from pathlib import Path
root = Path(__file__).parent
journal = Path({str(journal)!r})
args = sys.argv[1:]
with journal.open('a') as f:
    print(json.dumps(dict(args=args, exe=os.getenv('RUNEPAPER_RUNNING_EXE'),
                          running_set=os.getenv('RUNEPAPER_RUNNING_SET'), pid=os.getpid())), file=f)
if args == ['--check']:
    print('RESTART_READY runepaper, paperdrop' if (root/'staged').exists() else 'UPDATE_AVAILABLE runepaper, paperdrop')
elif not args:
    deadline = time.monotonic() + 40
    while not (root/'finish-install').exists():
        if time.monotonic() >= deadline:
            sys.exit('fixture did not release the install')
        time.sleep(.02)
    (root/'staged').touch()
    print('installed demo set')
elif args == ['--restart-tray']:
    owner = int((root/'controller-pid').read_text())
    mode = (root/'restart-mode').read_text()
    time.sleep(.15)  # Simulate talking to a service manager before it accepts the request.
    assert os.getppid() == owner, 'controller quit before the helper could finish'
    if mode == 'rejected':
        print('RESTART_QUEUED')  # A token must not override a failed exit status.
        sys.exit('tray service unavailable')
    if mode == 'managed':
        print('RESTART_QUEUED')
    else:
        assert mode == 'standalone'
        print('No managed tray')
    (root/('handoff-'+mode)).touch()
else:
    sys.exit('unexpected updater arguments')
''')
    mock.chmod(0o700)
    extra['PATH'] = str(bin_dir)  # Supply an executable on PATH in all test arms.

    def rows():
        return [json.loads(line) for line in journal.read_text().splitlines()] if journal.exists() else []

    def launch(label, *args, **env):
        return d.process(label, launcher, '--output', F['PEER'], *args,
                         extra={**extra, **env}, service=False)

    def ready(owner):
        window = F['window'](d, owner.pid)
        F['sway'](d, f'[con_id={window["id"]}]', 'resize', 'set', '900', '650')
        F['sway'](d, f'[con_id={window["id"]}]', 'move', 'position', 'center')
        return Path(f'/proc/{owner.pid}/exe').resolve(strict=True)

    stopped = []
    running_set = 'fixture runtime set'
    for label, env in [('unconfigured', {}), ('disabled', {'RUNEPAPER_UPDATER': ''})]:
        with launch(label, **env) as owner:
            stopped.append(owner.pid)
            ready(owner)
            push(d, label + '-app-settings', 'App Settings')
            S['status'](d, label + '-quiet-card', 'Quiet Mode')
            for words in ui_words(d, label + '-no-updates'):
                require(not any(re.sub(r'[^a-z]', '', w['text'].lower()) in
                                ('update', 'updates', 'updating', 'restart') for w in words),
                        f'{label}: unexpected update controls on screen')
            push(d, label + '-quit', 'Quit Papertoy Desktop')
            require(owner.wait(timeout=5) == 0 and not rows(), f'{label}: helper was invoked or Quit failed')
            receipt(d, f'PASS: {label} hides update controls and ignores the PATH helper')

    # CLI must take priority over even an explicitly empty environment setting.
    with launch('configured', '--updater', mock,
                RUNEPAPER_UPDATER='', RUNEPAPER_RUNNING_SET=running_set) as owner:
        stopped.append(owner.pid)
        (bin_dir / 'controller-pid').write_text(str(owner.pid))
        exe = ready(owner)
        until('automatic startup check', lambda: len(rows()) == 1)
        require(rows()[0]['args'] == ['--check'] and rows()[0]['exe'] == str(exe),
                'startup check used the wrong argv or executable identity')
        header_control(d, 'startup-update-pill', 'update')
        receipt(d, 'PASS: startup check renders the Update pill', executable=str(exe))

        push(d, 'select-magenta', 'Magenta')
        push(d, 'apply-magenta', 'Apply wallpaper')
        F['pixels'](d, 'wallpaper-before-update', F['PEER'], F['COLORS']['Magenta'])
        renderers = {d.args.renderer, d.args.renderer.with_name(f'.{d.args.renderer.name}-wrapped')}

        def wallpaper():
            for pid in package['direct'](owner.pid):
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    if Path(f'/proc/{pid}/exe').resolve(strict=True) in renderers:
                        return pid

        renderer = until('active wallpaper renderer', wallpaper)
        stopped.append(renderer)
        F['click'](d, *header_control(d, 'click-header-update', 'update'))
        until('explicit install started', lambda: len(rows()) == 2)
        require(rows()[1]['args'] == [], 'install must invoke the helper without arguments')
        header_control(d, 'installing-pill', 'updating')
        require(wallpaper() == renderer, 'updater replaced or stopped the wallpaper renderer')
        F['pixels'](d, 'wallpaper-during-update', F['PEER'], F['COLORS']['Magenta'])
        (bin_dir / 'finish-install').touch()
        header_control(d, 'restart-pill', 'restart')
        push(d, 'configured-app-settings', 'App Settings')
        until('visible Updates card heading', lambda: any(
            [word['text'] for word in line] == ['Updates']
            for line in F['read_ui'](d, 'updates-card-heading', enlarge=True)))
        S['status'](d, 'updates-card-restart-ready', 'restart RunePaper to use the new version')
        require([r['args'] for r in rows()] == [['--check'], [], ['--check']] and wallpaper() == renderer,
                'install did not follow up, restarted on its own, or changed playback')
        F['pixels'](d, 'wallpaper-after-update', F['PEER'], F['COLORS']['Magenta'])
        receipt(d, 'PASS: install keeps the same wallpaper running and exposes restart in Settings', renderer=renderer)

        (bin_dir / 'restart-mode').write_text('rejected')
        push(d, 'rejected-restart', 'Restart RunePaper')
        until('rejected restart helper settled', lambda: len(rows()) == 4 and not F['live'](rows()[-1]['pid']))
        require(owner.poll() is None, 'failed restart quit RunePaper before reporting status')
        S['status'](d, 'restart-error', 'tray service unavailable')
        require(owner.poll() is None and wallpaper() == renderer, 'failed restart stopped RunePaper or playback')
        receipt(d, 'PASS: failed restart shows an error and leaves playback alone')

        push(d, 'check-after-restart-error', 'Check for updates')
        S['status'](d, 'ready-after-restart-error', 'restart RunePaper to use the new version')
        (bin_dir / 'restart-mode').write_text('managed')
        push(d, 'managed-restart', 'Restart RunePaper')
        S['status'](d, 'restart-queued', 'Restarting RunePaper')
        require((bin_dir / 'handoff-managed').exists() and owner.poll() is None and wallpaper() == renderer,
                'managed restart did not acknowledge the handoff or quit ahead of the service manager')
        F['pixels'](d, 'wallpaper-while-restart-queued', F['PEER'], F['COLORS']['Magenta'])
        receipt(d, 'PASS: acknowledged managed restart waits for the service manager')
        push(d, 'quit-mock-managed', 'Quit Papertoy Desktop')
        require(owner.wait(timeout=5) == 0 and not F['live'](renderer), 'mock managed cleanup failed')

    (bin_dir / 'restart-mode').write_text('standalone')
    with launch('standalone', '--updater', mock, RUNEPAPER_RUNNING_SET=running_set) as owner:
        stopped.append(owner.pid)
        (bin_dir / 'controller-pid').write_text(str(owner.pid))
        ready(owner)
        F['click'](d, *header_control(d, 'standalone-restart', 'restart'))
        require(owner.wait(timeout=5) == 0 and (bin_dir / 'handoff-standalone').exists(),
                'standalone did not quit cleanly after the helper finished')
        receipt(d, 'PASS: standalone restart quits after the successful handoff')

    expected = [['--check'], [], ['--check'], ['--restart-tray'], ['--check'], ['--restart-tray'],
                ['--check'], ['--restart-tray']]
    observed = rows()
    require([row['args'] for row in observed] == expected and
            all(row['running_set'] == running_set for row in observed),
            'unexpected helper commands or the launcher runtime set was lost')
    stopped += [row['pid'] for row in observed]
    return stopped


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('package', 'renderer', 'egl-vendor', 'vulkan-icd'):
        parser.add_argument('--' + key, type=lambda s: Path(s).resolve(strict=True),
                            required=key in ('package', 'renderer'))
    parser.add_argument('--evidence', type=Path, required=True)
    args = parser.parse_args()
    args.with_tray = False
    logs = args.evidence.resolve()
    logs.mkdir(parents=True, exist_ok=False)
    require(ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, 'cannot claim fixture descendants')
    with tempfile.TemporaryDirectory(prefix='pp-up-') as root, contextlib.ExitStack() as stack:
        stack.callback(package['reap'])
        d = F['Desktop'](Path(root), logs, args)
        stopped = exercise(d, stack) + [p.pid for p in d.children.values()]
    F['SHARED']['checkpoint']()
    require(not any(map(F['live'], stopped)) and not Path(root).exists(), 'fixture teardown incomplete')
    receipt(d, 'PASS: updater package', stopped=stopped, runtime_removed=True)


if __name__ == '__main__':
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, F['SHARED']['interrupt'])
    main()
