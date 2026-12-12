# runepaper-pipes

A native Wayland wallpaper and screensaver that grows one 3D pipe at a time.
It needs Linux, EGL, OpenGL 3.3 Core, and a compositor with `wlr-layer-shell`,
`wl_compositor` v4 and `wl_output` v4. Fractional scaling uses `wp_viewporter`
and `wp_fractional_scale_v1` when available.

```sh
nix build .#default
./result/bin/runepaper-pipes
./result/bin/runepaper-pipes --screensaver --output DP-1 --theme jade --joints mixed
```

By default, every output shows the same scene on the background layer.
`--output NAME` follows a single connector. `--screensaver` selects a
click-through overlay: it does not lock the session, intercept input or
detect idle time. The launcher should stop it on activity. SIGINT and
SIGTERM exit cleanly.

When the compositor closes a layer, the engine releases that surface and
its output proxy without waiting for output removal. It will not reopen
the layer on the same global. Background mode waits for new outputs,
including reconnections. An overlay exits when its last selected layer
closes. Other displays keep their grown scene.

## Managed playback

Pass `--status-fd FD` with an inherited writable descriptor (decimal 3–2147483647),
normally the write end of a pipe. This option cannot be used with
`--export-still-png`. Read one newline-terminated ASCII event at a time:

- `WAITING_FOR_OUTPUT` means no target is connected after discovery, or the
  last target was removed or closed. In managed mode even an overlay stays
  alive and waits for a new output.
- `READY` means every current target has committed its first rendered frame.
  Targets are all outputs unless `--output NAME` selects one. This reports
  submission, not physical presentation.

An already connected target starts with `READY`, without a waiting event.
Events repeat only when the state changes. Drain the pipe while the engine
runs; closing the reader disables reporting without stopping playback.

## Playback and stills

- `--seed U64` selects a repeatable route. Without it the engine picks a random seed.
- `--frame-rate FPS` caps playback at 1–1000 frames per second (default 30).
  Each tick adds a starting ball or one segment. A pipe ends at a dead end or
  its seeded 110–200 segment limit. Once a pipe ends with at least 80% of the
  lattice occupied, the scene dissolves in tiles and the next scene begins.
- `--joints classic` uses toroidal turns. `mixed` substitutes balls and occasional
  procedural teapots. `--theme classic` and `--theme jade` select the Windows 95
  and Osaka Jade palettes without changing the walk.
- `--freeze-at N` stops at N segments or the end of the first scene, whichever
  comes first. Frozen surfaces redraw on configuration changes only.
- `--no-msaa` requests exactly zero samples instead of 4× multisampling.
  If EGL cannot create the 4× configuration, context or surface, the engine
  releases those resources and retries once with a verified zero-sample config.
- `--export-still-png WIDTH HEIGHT` writes a PNG to stdout and exits. It uses
  a surfaceless EGL display with an offscreen pixel buffer, not a Wayland
  connection. Dimensions must be 1–16383 within driver limits. The default
  still stops at 1000 segments. Pixel rounding can differ between drivers.

```sh
./result/bin/runepaper-pipes --seed 2 --freeze-at 1000 --theme classic \
  --export-still-png 1280 720 > pipes-classic.png
./result/bin/runepaper-pipes --seed 2 --freeze-at 1000 --theme jade --joints mixed \
  --export-still-png 1280 720 > pipes-jade.png
```

## Development

```sh
nix run .#build -- test --summary all
nix flake check
nix build --no-link .#default
# After nix build, with ImageMagick 7 and a working EGL driver:
bash tests/stills.sh ./result/bin/runepaper-pipes
# Requires sway, swaymsg, dbus-run-session and Python 3
dbus-run-session -- python3 tests/status.py ./result/bin/runepaper-pipes
```

The flake pins Zig 0.15.2 and provides Wayland, the protocol scanner, GLVND
and libpng. After fetching the inputs and dependencies, use `nix build
--offline` or `nix run --offline .#build -- test`. The runtime still needs a
working EGL vendor driver.

`src/model.zig` plans a self-avoiding walk on a 15×11×15 lattice. Separate
random streams control routes, colors and joints. `src/mesh.zig` emits only
new rings into a retained CPU mesh. `src/renderer.zig` reserves GPU storage
per scene, uploads changed byte ranges and issues one indexed draw per
rendered output. `src/main.zig` shares that context and simulation across
outputs, polling Wayland and a signal file descriptor between frames.
Output removal and resize do not rebuild the scene. Losing the compositor
connection itself ends the process.

## Provenance and license

GPL-3.0-only; see `LICENSE`. The simulation, geometry and shaders are a
clean-room recreation of the Windows effect, based on our retained-mesh
Pipes prototype, not Microsoft code or assets. The Zig implementation adds
bounded runs, terminal balls and aspect-aware framing. Wayland, layer-shell,
EGL setup and build files are adapted from PaperToy. Protocol XML retains
its own notices; `wayland.xml` is from Wayland 1.24.0 for compatibility with
the pinned Zig scanner.
