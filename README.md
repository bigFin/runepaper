# RunePaper

RunePaper manages animated GLSL wallpapers, screensavers, and lock-screen stills
on Linux Wayland. It pairs a [Rune](https://github.com/anomalyco/rune) desktop
interface with [PaperToy](https://github.com/bigFin/papertoy) for layer-shell
shader rendering.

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
- **Spatial render-quality presets & per-display overrides:** Choose **Native**,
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

## Documentation

- [Product specification](SPEC.md)
- [Engine interface draft](docs/engine-interface.md)
- [Apply and recovery lifecycle](docs/engine-lifecycle.md)
- [Nix binary cache](docs/nix-cache.md)
- [Project hub](PROJECT.md)
