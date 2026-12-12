# SPDX-License-Identifier: GPL-3.0-only
"""Run under dbus-run-session with a private headless Sway."""
import contextlib
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess as sp
import sys
import tempfile
import time


def interrupt(*_):
    raise KeyboardInterrupt


@contextlib.contextmanager
def process(*args, **kwargs):
    child = sp.Popen(args, **kwargs)
    try:
        yield child
    finally:
        child.terminate()
        try:
            child.wait(timeout=5)
        except sp.TimeoutExpired:
            child.kill()
            child.wait()
            raise


def output(name, action):
    result = sp.check_output(["swaymsg", "-r", "output", name, action], timeout=5)
    assert all(item["success"] for item in json.loads(result)), result


@contextlib.contextmanager
def client(*args, disconnect=False, full=False):
    read, write = os.pipe2(os.O_NONBLOCK)
    with os.fdopen(read, "rb", buffering=0) as reader, tempfile.TemporaryFile() as log:
        if disconnect:
            reader.close()
        if full:
            with contextlib.suppress(BlockingIOError):
                while True:
                    os.write(write, b"." * 4096)
        with process(sys.argv[1], "--status-fd", str(write), *args,
                     pass_fds=(write,), stderr=log, env=dict(os.environ, WAYLAND_DEBUG="client")) as child:
            os.close(write)
            offset = 0

            def expect(event, targets=0):
                nonlocal offset
                if event is None:
                    assert not select.select([reader], [], [], 0.3)[0], "unexpected transition"
                    return
                assert select.select([reader], [], [], 10)[0], event
                data = reader.read(1024)
                trace = os.pread(log.fileno(), log.tell() - offset, offset)
                offset += len(trace)
                assert data == event + b"\n", (data, trace[-1500:])
                # Ignore empty layer setup commits. Count distinct surfaces
                # with a real buffer attached and committed by the time READY arrives.
                surfaces = set()
                for match in re.finditer(rb"(wl_surface[@#]\d+)\.attach\(wl_buffer", trace):
                    if match[1] + b".commit()" in trace[match.end():]:
                        surfaces.add(match[1])
                assert len(surfaces) >= targets, trace[-2000:]
                assert not select.select([reader], [], [], 0.2)[0], "duplicate status or EOF"
                print(args, event.decode(), flush=True)

            yield expect
            assert child.poll() is None
            child.terminate()
            assert child.wait(timeout=5) == 0


signal.signal(signal.SIGTERM, interrupt)
with tempfile.TemporaryDirectory() as root:
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "SWAYSOCK", "I3SOCK"):
        os.environ.pop(key, None)
    os.environ.update(HOME=root, XDG_RUNTIME_DIR=root, XDG_CONFIG_HOME=root,
                      XDG_CACHE_HOME=root, XDG_DATA_HOME=root, XDG_STATE_HOME=root,
                      WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="2",
                      WLR_RENDERER="pixman", LIBGL_ALWAYS_SOFTWARE="1")
    config = Path(root, "config")
    config.write_text("xwayland disable\noutput * mode 640x360\n")
    with process("sway", "-c", str(config)) as sway:
        deadline = time.monotonic() + 10
        while True:
            sockets = list(Path(root).glob("wayland-*"))
            ipc = list(Path(root).glob("sway-ipc.*.sock"))
            if ipc and any(p.is_socket() for p in sockets):
                break
            assert sway.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
        os.environ.update(WAYLAND_DISPLAY=next(p.name for p in sockets if p.is_socket()),
                          SWAYSOCK=str(ipc[0]))
        with client() as expect:
            expect(b"READY", 2)
            output("HEADLESS-1", "disable")
            expect(None)
            output("HEADLESS-2", "disable")
            expect(b"WAITING_FOR_OUTPUT")
            with client() as empty:
                empty(b"WAITING_FOR_OUTPUT")
            output("HEADLESS-1", "enable")
            expect(b"READY", 1)
        with client("--output", "MISSING-1") as expect:
            expect(b"WAITING_FOR_OUTPUT")
        with client("--output", "HEADLESS-2", "--screensaver") as expect:
            expect(b"WAITING_FOR_OUTPUT")
            output("HEADLESS-2", "enable")
            expect(b"READY", 1)
            output("HEADLESS-2", "disable")
            expect(b"WAITING_FOR_OUTPUT")
            output("HEADLESS-2", "enable")
            expect(b"READY", 1)
        with client("--output", "MISSING-1", disconnect=True):
            time.sleep(0.5)
        with client("--output", "MISSING-1", full=True):
            time.sleep(0.5)
