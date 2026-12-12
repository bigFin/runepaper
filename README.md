# RunePaper

RunePaper manages animated wallpapers, screensavers, and lock-screen stills
on Linux Wayland. It pairs a [Rune](https://github.com/anomalyco/rune) desktop
interface with [PaperToy](https://github.com/bigFin/papertoy) for layer-shell
shader rendering and a [native 3D Pipes engine](engines/pipes/README.md).

![RunePaper Library in Osaka Jade Transparent, with JadeRibbons running live as wallpaper and RuneDodeca in the silent live preview pane](docs/images/runepaper-library.png)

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

See [Nix binary cache setup](docs/nix-cache.md) for CI publishing details.

## What it does

- **Unified Library with bundled shaders:** Ships seven ready-to-run GPL-3.0-only
  shaders (`RuneDodeca`, `JadeRibbons`, `DriftField`, `SolarisRings`,
  `TideCaustics`, `Pipes`, and `Tidelines`) alongside your own shader folders.
  Browsing and silent live/still previews run in a Bubblewrap sandbox and never
  interrupt your active wallpaper until you click **Apply wallpaper**.
- **3D Pipes (Native Engine):** Choose this Local Library item for silent
  OpenGL 3.3 rendering, distinct from the bundled `Pipes.glsl` shader. Pick a
  theme and joint style. Leave Seed blank for a new route at each start or
  enter a decimal integer from `0` to `18446744073709551615` to repeat one.
  Settings offers display selection and an FPS cap (the engine defaults to
  30 FPS). Preview and lock-screen export show the scene at 450 segments.
  **Use as screensaver** saves the style independently of wallpaper Apply.
  Pause stops the engine; Resume starts a new scene from the saved settings.
- **PaperToy render-quality presets & per-display overrides:** Choose **Native**,
  **Balanced (75%)**, **Economy (50%)**, or **Custom** render sizes independently
  of frame rate, globally or per monitor, without changing display modes.
- **Independent Wallpaper, Screensaver, and Lock Screen still:** Set a separate
  shader and render budget for idle screensavers, toggle screensaver admission
  on or off from Settings or the tray without touching wallpaper playback, and
  export a static PNG for lock screens like Hyprlock.
- **Tray-first desktop behavior:** Starts quietly in the system tray at sign-in
  without auto-starting wallpaper or audio capture. Features a spinning
  transparent dot-dodecahedron tray icon and toolbar emblem while playing,
  **Quiet mode** to halt all managed playback and audio capture, and full
  reduced-motion respect.

![RunePaper Settings showing spatial render-quality presets, per-display targets, screensaver toggle, and audio controls over JadeRibbons](docs/images/runepaper-settings.png)

## Home Manager

Add RunePaper as a flake input, import `runepaper.homeManagerModules.default`,
and enable the tray service:

```nix
programs.papertoy.enable = true;
```

By default, the module installs `papertoy-desktop`, `papertoy-screensaver`, and
`papertoy-recover-wallpaper` and starts the controller in `--tray-only` mode at
graphical sign-in.

## Native engine packaging

Build the standalone engine from the repository root with `nix build .#pipes`.
The desktop package includes it automatically. The desktop wrapper supplies
`RUNEPAPER_PIPES_ENGINE` so the existing launcher arguments stay compatible;
`--pipes-engine PATH` overrides this default. The screensaver wrapper supplies
`--pipes-engine PATH` directly. The idle manager still passes the profile,
fallback shader, and one or more `--output NAME` options. Native selections
use the same atomic `screensaver.glsl` snapshot slot as GLSL and bundles, with
a distinct binary header. Choosing another item replaces the selection.

## Documentation

- [Product specification](SPEC.md)
- [Engine interface draft](docs/engine-interface.md)
- [Apply and recovery lifecycle](docs/engine-lifecycle.md)
- [Nix binary cache](docs/nix-cache.md)
- [Project hub](PROJECT.md)
