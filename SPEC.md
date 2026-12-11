# RunePaper living spec

**Status: working draft.** This records intended behavior, not shipped
features. See the [project hub](PROJECT.md) for progress and the next step.

## Product

RunePaper is a desktop wallpaper and screensaver manager built with Rune.
It provides one Library and one set of playback controls across supported
engines. The first engine is the
[PaperToy fork](https://github.com/bigFin/papertoy). PaperToy remains usable
as a standalone renderer without RunePaper.

- **Library.** Keep the pasteable GLSL workflow: create, edit, preview, and
  save without applying. Other kinds of content use the editor or controls
  their engine supports. Adding a wallpaper is not the same as installing an
  engine.
- **Wallpaper.** Apply changes explicitly, with display selection and
  render preferences independent of the screensaver. Preserve the last
  confirmed content and settings so Retry or Restore does not substitute a
  file that changed on disk. Startup stays opt-in and tray-only. Sign-in
  does not open Settings, restore wallpaper, or start capture. Opening
  Settings manually does not restore wallpaper or start capture; Apply is
  explicit. The managed tray service restarts on unexpected failure, while
  an explicit Quit from the tray exits cleanly and stays closed.
- **Screensaver.** Keep a separate saved selection and defaults. The idle
  manager decides when it can run, and the managed screensaver launcher
  starts an overlay only when a RunePaper controller is open on that
  display (closing the app from the tray skips future idle launches;
  reopening it re-enables them; this gates launch admission rather than
  terminating an already-running overlay during a brief tray restart).
  Suppress only managed wallpaper on
  covered displays once the overlay is ready there; resume the same
  wallpaper after dismissal or failure. Leave uncovered displays and
  standalone renderers alone.
- **Quiet mode.** Stop owned animation, capture, and automatic previews.
  Turning Quiet off does not restart wallpaper or capture. It leaves other
  applications, standalone rendering, and the screen locker alone.
- **Separate playback switches (follow-up).** Give Wallpaper and
  Screensaver independently labeled on/off controls. Turning one off
  keeps its saved selection and settings and leaves the other enabled if
  it was already enabled. Turning Screensaver on permits future idle
  activation; it does not launch an overlay now. Keep the existing
  explicit-start and audio rules for Wallpaper. Quiet remains the global
  override. Decide whether enabled states persist across sign-in when
  designing the controls; no choice should imply automatic restore.
- **Lock-screen artwork.** Export a still explicitly at its own resolution,
  with no FPS setting. Failed or cancelled export preserves the previous
  still. The locker owns authentication and background selection; nothing
  renders at lock time.

## Engines

RunePaper owns playback policy and the settings the user confirms. Each
engine owns rendering and its simulation. Start with a PaperToy adapter over
its existing renderer protocol. The [engine interface draft](docs/engine-interface.md)
defines the minimum handshake, playback and readiness events, and recovery
behavior. Validate it with a second engine before promising a public plugin
standard.

The Engines page should be able to detect and enable an existing engine
without replacing an externally managed install. Start with known engines
and explicit user choice. No marketplace, arbitrary native plugins, or
browser integration is part of the first migration.

For stateful content, keep durable settings and seed, the logical scene,
rebuildable GPU resources, and per-display image history separate. Resize
must not reset or advance the scene. Mirrored displays can share a
simulation that advances once per tick while keeping separate views and
history. Earlier passes in the current frame and the previous completed
frame are distinct inputs.

## Related specs

- [Audio controls](docs/audio-controls.md): defaults, per-item overrides,
  confirmed values, and engine-specific controls.
- [Rendering experiments](docs/rendering-experiments.md): what to measure
  before choosing another engine or content format.
- [PaperToy migration](docs/papertoy-migration.md): parity and rollback gates
  before the PaperToy fork's `master` becomes renderer-only.
