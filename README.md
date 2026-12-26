# RunePaper

RunePaper manages animated GLSL wallpapers, screensavers, and lock-screen stills
on Linux Wayland. It pairs a [Rune](https://github.com/anomalyco/rune) desktop
interface with [PaperToy](https://github.com/bigFin/papertoy) for layer-shell
shader rendering.

![RunePaper running an audio-reactive holographic dodecahedron shader over a misty conifer wallpaper on Wayland with Sitka Shell and the animated RunePaper export watermark](docs/images/runepaper-demo.gif)

![RunePaper running on Wayland with Sitka shell, Gemmarium Turbulent live as wallpaper, and Fractal Pyramid open in the silent preview and inline GLSL editor](docs/images/runepaper-desktop.jpg)

## Quick start (Nix)

```sh
nix run github:bigFin/runepaper
```

To skip building Rune and the Rust companion from source, pull prebuilt Linux
closures from [Cachix](https://app.cachix.org/cache/bigfin-runepaper):

```sh
cachix use bigfin-runepaper
```

Or pass the cache on a single command:

```sh
nix run github:bigFin/runepaper \
  --extra-substituters https://bigfin-runepaper.cachix.org \
  --extra-trusted-public-keys bigfin-runepaper.cachix.org-1:Uv1aUJbYUzpOKX6o2QJuuB8AVGPkyi2iUK0FpK14Qk0=
```

See the [installation guide](docs/INSTALL.md) for optional engines, native
tarballs, and distro dependencies. See [Nix binary cache setup](docs/nix-cache.md)
for CI publishing details.

## What it does

- **Local library, inline editor, and opt-in Shadertoy browser:** Manage your own
  GLSL shaders and multi-pass `.ptbundle` packages alongside the bundled
  `Tidelines` example, edit and validate GLSL inline, or switch to the
  **Shadertoy** tab to search and import compatible single-pass and multi-pass
  shaders. Browsing and silent live/still previews run in a Bubblewrap sandbox
  and never interrupt your active wallpaper until you click **Apply wallpaper**.
- **Community shaders:** Browse 20 original GPL-3.0 shaders offline, including
  audio-reactive oscilloscope waves, a cobalt nebula, jade vaults, and neon rain.
- **Spatial render-quality presets & per-display overrides:** Choose **Native**,
  **Balanced (75%)**, **Economy (50%)**, or **Custom** render sizes independently
  of frame rate, globally or per monitor, without changing display modes.
- **Separate wallpapers on each monitor:** In **Wallpaper → Hardware & Displays**,
  choose **Per Monitor**, select a connector, then use **Apply to** that monitor.
  Switching rows keeps each monitor's draft without starting playback. Only one
  monitor captures audio at a time. Applying in **All Displays** replaces the
  separate assignments with one shared wallpaper.
- **Scenes:** Open **Scenes** in the Wallpaper workspace to save the last
  confirmed setup, including all monitor assignments. **Load & Apply** recalls
  it without needing the original GLSL library file. The tray lists up to
  eight saved scenes for quick switching. Tray scenes are disabled in Quiet
  mode, and a scene that uses the microphone opens Settings for fresh
  permission. Native engines and external preset files still need to be available.
- **Auto-Cycle Playlist:** In **Scenes**, choose **Favorites** or **Saved
  Scenes** and an interval of 5, 15, 30, or 60 minutes. Auto-cycle runs only
  while wallpaper is playing and automatically skips items that use a microphone.
- **Audio-reactive playback:** Choose **Off**, **System playback**,
  **Microphone**, or **System + Microphone** with ephemeral microphone
  authorization, global defaults, strength controls, and per-item overrides.
  While **System playback** wallpaper is running, opt in to **Live desktop
  meter** in **Experimental** or under **Wallpaper → Shader & Audio** to see
  bass, mid, treble, and kick levels.
  The meter is off by default, uses the renderer's existing capture, and
  stops polling when the bars are hidden.
- **External beat clock:** Enable **Beat clock** for PaperToy, 3D Pipes, or
  MilkDrop, or use **Every N bars** in MilkDrop or PaperX, to receive `PAPERBEAT/1` from
  Artery or an Ableton bridge on
  `127.0.0.1:41920`. You can change the port. Keep **Audio Source** set to
  **Off** for clock-only playback: this never opens an audio device. Each
  independent wallpaper with a receiver needs a different port. Previews,
  screensavers, and exports do not open the receiver. Quiet stops it along
  with wallpaper playback. For a running PaperToy wallpaper, **Shader & Audio**
  shows the receiver's port and whether it is waiting, locked, or has expired.
  A lock shows the tempo and whether the sender's transport is paused. RunePaper
  reads this status over the existing renderer pipe; it does not open its own
  listener. A delayed reply can hide stale status without stopping the wallpaper.
  Older PaperToy builds still work with the recipes they support but may not
  report clock status.
- **Video Export Studio:** Under **Experimental**, open **Export Video
  (WAV → MP4)** to render Local or Community GLSL, 3D Pipes, MilkDrop, or
  PaperX (XScreenSaver). Export a Saved Scene without applying it, and pick
  a monitor when the scene has multiple assignments. A saved GLSL shader
  still exports if its original library file is gone. Choose a resolution,
  30 or 60 fps, a silent duration or WAV file, and an optional animated
  watermark. PaperX exports silent video only. GLSL supports background image
  compositing and can use one of 16 beat recipes and 9 visual styles from the
  WAV even when wallpaper Audio Source is Off. Leave clip length blank for
  the full WAV or enter a maximum in seconds. Export requires optional
  `ffmpeg` on `PATH` (or `--ffmpeg PATH`), does not capture audio or interrupt
  wallpaper, and saves under the profile's `exports` folder by default.
- **Independent Wallpaper, Screensaver, and Lock Screen still:** Set a separate
  shader and render budget for idle screensavers, toggle screensaver admission
  on or off from **App Settings** or the tray without touching wallpaper
  playback, and export a static PNG for lock screens like Hyprlock.
- **Tray-first desktop behavior:** Starts quietly in the system tray at sign-in
  without auto-starting wallpaper or audio capture. Features a spinning
  transparent dot-dodecahedron tray icon and toolbar emblem while playing,
  **Quiet mode** to halt all managed playback, audio capture, and automatic
  previews. Find it in **App Settings**. Turning it off leaves playback paused
  unless you explicitly choose to resume.

**Keyboard shortcuts:** **Ctrl+Enter** applies wallpaper when Apply is available.
**Ctrl+R** shuffles the visible Local or Community shaders, or makes a new
MilkDrop DNA Mashup. **Ctrl+P** pauses or resumes wallpaper. **Ctrl+F** focuses
Local or Community search. **Escape** clears that search or closes Manage
folders. Editing fields and the GLSL editor keep their own keys, except for
Escape in shader search.

## Home Manager

Add RunePaper as a flake input, import `runepaper.homeManagerModules.default`,
and enable the module:

```nix
programs.papertoy.enable = true;
```

By default, the module installs `papertoy-desktop`, `runepaper-ctl`,
`papertoy-screensaver`, and `papertoy-recover-wallpaper`, registers the `RunePaper` desktop entry
(`io.github.bigFin.PapertoyDesktop.desktop`), and starts the controller in
`--tray-only` mode at graphical sign-in.

## Local controls for keybindings and status bars

With the companion running in the current Wayland session, use `runepaper-ctl`
or `papertoy-desktop ctl`. For example:

```sh
runepaper-ctl status --json
runepaper-ctl --monitor DP-1 toggle-pause
runepaper-ctl scene 'Evening desk'
runepaper-ctl next
runepaper-ctl color-roll 42
```

Status includes running and paused state, Quiet mode, per-display engine and
saved shader or preset, matching Saved Scene, and beat-clock lock. `next` and
`prev` step the active playlist, or step a running PaperDrop preset when no
playlist is active. `color-roll [seed]`, `color-undo`, `remash [seed]`, and
`undo` change only live PaperDrop playback and never save transient changes.
`pause`, `resume`, and `toggle-pause` operate on all displays by default.
Use `--monitor NAME` to target an independent assignment; a shared renderer
covering all displays cannot be paused on just one. Scene names match exactly.

These commands cannot turn off Quiet or approve a microphone. If playback
would require microphone consent, the command exits nonzero and prints
`MicrophoneConsentRequired`. Open Settings to start and confirm it explicitly.
The private socket is `$XDG_RUNTIME_DIR/runepaper/control.sock`, accepts only
your Linux user, and handles no commands outside the list in `runepaper-ctl
--help`. `--socket PATH` overrides the client path for isolated testing.

See the [Niri, Waybar, and Quickshell kit](docs/niri-quickshell.md) for desktop
bindings and the opt-in OSC, RawMIDI, and Auto-Scene controls.

## Optional 3D Pipes wallpapers

Install [paperpipes](https://github.com/bigFin/paperpipes) on `PATH`, set
`RUNEPAPER_PIPES_ENGINE` to its executable, or pass `--pipes-renderer PATH`
when starting the RunePaper controller. The command-line path takes priority,
then the environment variable, then `PATH`. An explicitly empty environment
variable disables `PATH` discovery. In Home Manager, you can set
`programs.papertoy.pipesPackage` to your chosen `paperpipes` package instead.

Select **3D Pipes** in the **Wallpaper** engine row. Choose from sixteen themes
and Classic, Mixed, Teapot, Crystal, or Gear joints. You can adjust pipe radius,
camera and camera speed, finish, wireframe, glow, growth speed, pipe count,
seed, displays, and FPS cap. Use PaperPipes `bb0a65c` or newer for Crystal,
radius, camera speed, and glow in wallpaper, preview, and video export.
Use `1b7ed4c` or newer for Gear, energy pulse, and the Catppuccin, Gruvbox,
Dracula, and Rose Pine themes. Pulse is off at `0` and can be set up to `2`.
Compatible versions apply style changes without restarting the wallpaper.
The preview never captures audio.
Wallpaper audio is off by default;
system playback and microphone are separate choices, and microphone capture
requires confirmation for each start. With per-monitor wallpapers, only one
display can own audio at a time. If the executable is absent, RunePaper hides
the option and keeps any saved Pipes wallpaper.

## Optional MilkDrop wallpapers

Install [paperdrop](https://github.com/bigFin/paperdrop) (libprojectM v4) on
`PATH`, set `RUNEPAPER_DROP_ENGINE` to its executable, or launch RunePaper
with `--drop-renderer PATH`. The command line takes priority over the
environment, and an explicitly empty `RUNEPAPER_DROP_ENGINE` disables `PATH`
lookup. Home Manager can configure `programs.papertoy.dropPackage` instead,
independently of `pipesPackage`. Neither engine is required.

Choose **MilkDrop** in the **Wallpaper** engine row to use the bundled starters,
open a local `.milk` preset or folder, or blend a second preset and adjust the
effects, including Vignette and Chromatic in Post-FX. The silent preview uses
a synthetic beat, never your audio. On a compatible running PaperDrop,
**Apply wallpaper** can change the blend mode, update effects, reroll a DNA Mashup, switch between
individual Deck A starters, or change the Deck B starter or turn it off without
restarting the wallpaper. Audio is off by default, and starting microphone capture requires
confirmation. RunePaper hides the MilkDrop source if paperdrop is unavailable and leaves any saved
MilkDrop profile unchanged. **Experimental → External Engines** shows which
executables RunePaper found and how to configure missing engines.

PaperDrop `9791650` adds a 48-starter catalog you can filter by mood in either
deck. The filter changes what the picker shows, not the wallpaper playlist.
With **All Starters** or **Folder** on Deck A, choose **Every N seconds**
(5–86400) or **Every N bars** (1–64) to crossfade between presets; Deck B
stays on its selected preset. Bar cycling enables the beat clock and only
switches while the external transport is locked and playing. You can still use
**Preset duration** for the previous behavior or with an older binary.
Explicit cycling applies to wallpaper only, not previews or exports.

PaperDrop `f05ce3c` adds **Double preset (.milk2)**. A file supplies both
decks and their blend unless you override it, and can be used in previews,
video exports and Saved Scenes. **Export .milk2** saves a dual-deck selection
or another copy of an imported pair in the profile's `double-presets` folder
without overwriting files. Set **Speed** from 0.25 to 3, or use **Hardcut** on
a running playlist with audio or a beat clock. **Randomize Color**, **Undo
Color**, **Remash**, and **Undo Preset** change the running wallpaper only.
Apply or restart to return to saved settings; these buttons do not change Scenes.

When **System playback** is selected in PaperToy, 3D Pipes, or MilkDrop,
enter a playback app name or choose **Discover live apps**. Discovery needs
`pw-dump` on `PATH`; manual entry works without the discovery tool. Leave the
name blank to capture system playback as before. A selected app that is not
playing stays silent. Previews and video exports never capture live app audio,
and discovery does not ask for microphone consent.

## Optional XScreenSaver wallpapers

Install [paperx](https://github.com/bigFin/paperx) on `PATH`, or set
`RUNEPAPER_PAPERX` to its executable before starting RunePaper. An empty
override disables discovery. The **XScreenSaver (paperx)** tab explains what to
install if the executable is missing. No paperx package is required by RunePaper.

Search the catalog by hack name, ID, or description, or use **Random** to choose
another match. You can set the wallpaper's FPS and render scale per monitor,
save it in a Scene, and swap fixed hacks or adjust FPS and render scale without
restarting a compatible fixed-mode renderer. With a recent PaperX, choose
**Every N seconds** or **Every N bars** to rotate among random hacks. Limit
the pool to 2D or OpenGL and exclude individual hack IDs. Rotation needs at
least two eligible hacks. If the installed catalog can't resolve an exclusion
or doesn't identify hack categories, RunePaper rejects the corresponding
rotation request without replacing the running wallpaper. Older catalogs still
work in fixed mode. Bar cycling uses an external beat clock on the configured
port. The bar boundary starts warming
the next hack; it switches only once that hack is ready. This rotation is
separate from the global Auto-Cycle Playlist. Previews and **Start XScreenSaver
now** use the selected fixed hack without starting audio capture or a beat clock.
With PaperX `89ee66f` or newer, set **Hack crossfade** to 0–2000 ms for live
hack changes and rotation. Leave it at `0` for instant swaps and older engines.
Previews and video exports do not use this setting.

With PaperX Round 9 or newer, **PaperX Audio & Beat Effects** offers desktop
audio, one playback app, or microphone capture. Microphone capture requires
explicit confirmation for each new stream. PaperX audio and the beat clock
are mutually exclusive; bar rotation requires the beat clock. **Beat Pulse**,
**Beat Glow**, and **Vignette** range from 0 to 1. Applying only those effects
in fixed-hack mode keeps the existing PaperX process and hack running. Zero
effects and audio Off remain compatible with older PaperX versions.

Preview and Video Studio use the selected effects without capturing audio.
Use **PaperX preview test beat** or **Simulate a PaperX beat for this export**
to try simulated beats. The MP4 remains silent. **Ctrl+F** focuses PaperX
hack search, and **Escape** clears it.

## Import a local GLSL shader

In **Wallpaper → Local**, select **Import GLSL / Shadertoy**. Paste a standalone
GLSL shader or choose a `.glsl` or `.frag` file, then enter a name and select
**Validate & Save GLSL**. RunePaper checks the source locally, saves it to the
writable shader library without replacing existing files, and selects it for
preview. **Open Shadertoy** hands the site's fixed address to your default
browser; RunePaper does not fetch the page or shader code. Local import does
not import external textures.

For a local multi-pass Shadertoy project, select **Add Shadertoy passes and
channels** in the same form. Paste Image and, optionally, Common and Buffers
A through D. Each render pass has `iChannel0` through `iChannel3` bindings for
None, a buffer, or Audio. **Validate & Save Bundle** saves one `.ptbundle` for
Local preview, wallpaper, and Video Studio. This does not change the default
single-file import. Introducing an Audio binding does not grant capture
permission; silent preview and wallpaper remain available.

The Community catalog includes four original feedback bundles: **Ink
Currents** advects two dyes through a curl field, **Moss Turing** grows
reaction-diffusion colonies, **Phosphor Trails** accumulates orbital light, and
**Ripple Basin** propagates intersecting waves. They animate in silence and
respond to audio or beat-clock pulses when enabled. Search for `multi-buffer`
or `single-pass` in Community or Local. Search also matches Community titles,
authors and tags, and Local `// Title:`, `// Author:` and `// Tags:` headers.
MilkDrop starter search matches names and moods, PaperPipes search matches
theme names, and PaperX search matches IDs, labels, descriptions and category.

You can also drop one `.glsl`, `.frag`, `.milk`, or `.milk2` file on the
RunePaper window. A checked shader opens the Local import form; a checked
preset opens the MilkDrop draft using a private library copy. Neither action
applies a wallpaper. RunePaper rejects symlinks, special files, files over
1 MiB, and invalid contents and reports the reason in the window.

## Optional runtime updates

If you have a trusted external updater, set `RUNEPAPER_UPDATER` to its
executable or pass `--updater PATH` when starting the RunePaper controller.
The command-line path takes priority. An empty environment variable disables
updates unless you pass the flag. RunePaper never searches `PATH` for an
updater. Without one, it shows no update controls and runs no update checks.

When you open Settings, RunePaper can check once every 30 minutes. Quiet mode
blocks automatic checks; **App Settings → Updates** still lets you check
manually. Installing stages the update without interrupting playback. When
you're ready, save or discard any unsaved shader edits, then click
**Restart RunePaper** to use the staged version.

An updater must implement these commands:

- `--check`: exit successfully and print `UP_TO_DATE`, `UPDATE_AVAILABLE`, or
  `RESTART_READY` on the first non-empty stdout line. The last two may include
  a short summary after a space. RunePaper gives the check 15 seconds and sets
  `RUNEPAPER_RUNNING_EXE` to the running companion executable when available.
- No arguments: stage a prebuilt update within 180 seconds without restarting
  RunePaper. After success, RunePaper checks again. Report `RESTART_READY`
  until the staged version is running. The follow-up check determines the
  status; installation logs do not tell RunePaper whether it needs to restart.
- `--restart-tray`: request the replacement tray after the user clicks
  **Restart RunePaper**. For example, a managed installation can use
  `systemctl --user restart --no-block papertoy-tray.service`. After the service
  manager accepts the request, print `RESTART_QUEUED` on the first non-empty
  stdout line and exit successfully. RunePaper waits for the service manager
  to stop it. For a standalone launch, exit successfully without this line;
  RunePaper quits and you can reopen it from the staged launcher. RunePaper
  waits up to five seconds for the helper and stays open if it reports failure.

RunePaper passes through `RUNEPAPER_RUNNING_SET` when the launcher sets it.

## Documentation

- [Product specification](SPEC.md)
- [Engine interface draft](docs/engine-interface.md)
- [Apply and recovery lifecycle](docs/engine-lifecycle.md)
- [Nix binary cache](docs/nix-cache.md)
