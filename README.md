# RunePaper

RunePaper manages animated wallpapers and screensavers on Linux Wayland.
It uses [Rune](https://github.com/anomalyco/rune) for the desktop interface
and [PaperToy](https://github.com/bigFin/papertoy) to render GLSL shaders.

Run it with Nix flakes:

```sh
nix run github:bigFin/runepaper
```

Browse the bundled screensavers in the Library or add your own shader folders.
Spatial render presets set the resolution as a percentage of the display size,
independently of the frame rate. You can turn the screensaver on or off from
Settings or the tray without changing wallpaper playback or Quiet mode.

For Home Manager, import `runepaper.homeManagerModules.default` from the
flake input and set `programs.papertoy.enable = true;`. The app starts in
the tray at sign-in by default.

See the [product spec](SPEC.md) for the design and [project hub](PROJECT.md)
for progress and next steps.
