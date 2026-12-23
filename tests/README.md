# RunePaper package checks

Build `.#desktop` with the checked-in lock. Use the exact `bin/papertoy`
passed to `--renderer` by the returned package's `bin/papertoy-desktop`.
The tests do not require changing the default Nix profile or signing in.

```sh
desktop=$(nix build --no-link --print-out-paths .#desktop)
python3 tests/desktop-package.py --package "$desktop" \
  --renderer "$renderer" --evidence "$new_evidence_dir"
python3 tests/lock-still-cli.py "$desktop/libexec/validate-glsl"
python3 tests/validator-isolation.py "$desktop/libexec/validate-glsl" "$new_trace_dir"
python3 tests/preview-cli.py "$desktop/libexec/validate-glsl"
python3 tests/community-shaders.py "$desktop/libexec/validate-glsl" --evidence "$new_shader_evidence_dir"
```

The desktop fixture uses a temporary Nix profile, private Sway and D-Bus,
and a private PipeWire graph with synthetic devices. It needs Sway 1.12,
grim, gtk-launch, tesseract with English data, PipeWire with the synthetic
`audiotestsrc` SPA plugin, and WirePlumber.
You can supply the renderer's Mesa EGL JSON with `--egl-vendor` and a software
Vulkan ICD for the companion with `--vulkan-icd`. The app starts with an empty
`PATH`. The sign-in cases run the legacy entry's command and the managed tray
command, not an actual user sign-in. `--with-tray` also checks the status
notifier icon in a private tray.

The desktop fixture saves a Scene, restarts in Quiet mode, and recalls the
scene through **Load & Apply (exit Quiet)**. It also checks that Ctrl+P pauses
and resumes playback without modifying the confirmed profile, and that it
does nothing while entering a scene name.

The Community fixture validates every shader in Mesa and captures silent and
Test Beat frames at 16:9, 21:9 and 9:21. It holds time constant when comparing
audio and uses tiles at the larger aspect ratios because the Test Beat CLI
has a fixed framebuffer. Unmodified silent shaders are also exported into
native-size ultrawide framebuffers.

To verify optional runtime updates without contacting an update server or
restarting a live tray, use a mock updater on the same private Sway fixture:

```sh
python3 tests/updater-package.py --package "$desktop" --renderer "$renderer" \
  --evidence "$new_updater_evidence_dir"
```

The fixture checks strict path discovery, the automatic check and header
controls, continued wallpaper playback during installation, and the acknowledged,
standalone, and failed restart handoffs. It does not use the host's updater
or systemd service.

To exercise the opt-in live desktop meter on the same package:

```sh
python3 tests/live-meter.py --package "$desktop" --renderer "$renderer" \
  --evidence "$new_meter_evidence_dir"
```

This also needs `strace` and `pw-play`. It plays a pulsed three-band tone on
the private default sink, checks the four rendered bars and the actual managed
wire requests, and watches for extra recorder processes and streams. It verifies
that toggling off, folding the panel, switching away from the meter, hiding
Settings, and pausing stop pulls. Wallpaper and Experimental share the same
opt-in; App Settings does not request samples.

The preview CLI's default gate requires valid GLSL without a trailing newline
to work. For the published bring-up pin only, `--baseline-final-newline`
exercises the other preview and formatter checks and prints that parity is
open. `--auto-backend {gpu,software}` checks the actual Mesa backend; a bound
render node and a valid frame alone do not prove hardware rendering. Use
`strace` for isolation independently of the frame checks.

The Community check validates all offline shaders and saves silent, Test beat,
21:9 landscape, and 9:21 portrait frames of the audio-reactive additions. It
compares the same shader time in both live modes to separate the audio response
from ordinary animation.

The Nix desktop build runs the companion's locked Rust tests. Run the separate
profile-store lock with `cargo test --locked --manifest-path
desktop/profile-store/Cargo.toml`. `tests/home-manager.nix` takes a
Home Manager flake and the RunePaper flake as `homeManager` and `papertoy`
respectively and evaluates the generated package, service and marker choices
without activating a configuration.

To exercise independent wallpapers in the packaged Settings window:

```sh
python3 tests/multi-monitor.py --package "$desktop" --renderer "$renderer" \
  --evidence "$new_monitor_evidence_dir"
```

The fixture uses private Sway with one landscape and one portrait output. It
selects distinct shaders through the real Settings UI, samples both compositor
outputs, and checks that updating one assignment does not replace its peer's
renderer. Pause, Resume, Quiet, and Quit cover both children. Audio, CAS failure,
mixed engines, and connector removal/reconnect also have mock-renderer tests.

To verify the optional external engine, build `paperpipes` independently at
`e12e5d5` or a compatible newer revision, then pass its launcher to
the private Sway fixture:

```sh
pipes=$(nix build --no-link --print-out-paths /path/to/paperpipes#default)
python3 tests/pipes-package.py --package "$desktop" --renderer "$renderer" \
  --pipes "$pipes/bin/paperpipes" --evidence "$new_pipes_evidence_dir"
```

This checks animated previews, theme, motion, camera, and finish edits, both
wallpaper handoffs, microphone consent and capture shutdown, and child cleanup
on Hide, tab switch, and Quit. Pass `--older-pipes` with a pre-stream executable
to verify still preview and wallpaper startup with the default settings.

To verify MilkDrop, build paperdrop independently at `5e9f1f3` or a compatible
newer revision that supports preview and live control. The fixture can also check
handoffs to and from 3D Pipes; omit
`--pipes` to skip those two handoffs.

```sh
paperdrop=$(nix build --no-link --print-out-paths /path/to/paperdrop#default)
python3 tests/drop-package.py --package "$desktop" --renderer "$renderer" \
  --drop "$paperdrop/bin/paperdrop" --pipes "$pipes/bin/paperpipes" \
  --evidence "$new_drop_evidence_dir"
```

The fixture observes the private PipeWire graph through preview and silent
playback. It exercises both bundled decks, a Mashup reroll and `.milk` export,
and post-FX preview and Apply. It checks that live updates keep the renderer PID
and that a live Mashup keeps the desktop capture stream and stereo links. It
also checks Quit with a running wallpaper and a stalled preview, and verifies
that disabled discovery doesn't write the saved profile. Pass `--older-drop`
with a pre-stream executable to verify still preview and legacy wallpaper startup.
