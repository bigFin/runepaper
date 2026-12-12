# PaperToy Desktop artwork

## Tidelines still

`tidelines.png` is an unmodified 384 × 216 wallpaper-only capture of the repository's original `src/tidelines.glsl`, not a stock illustration. Papertoy rendered its bundled demo with audio disabled on a private Wayland output. The frame was sampled 750 ms after the first recognizable frame; this does not specify the shader's exact time uniform. There is no playback effect, crop, grade or overlaid text. The renderer is not invoked to display this image.

- Shader SHA-256: `73bdb285fa192348e5c978a1537181940b7add03e02b9ed14635425ee664da72`. `../../examples/Tidelines.glsl` is a byte-for-byte copy, including its original GPL-3.0-only notice.
- PNG SHA-256: `14e39b04bc8dd1195616314b23b6f37e5eac79ef1bea132c5bcdef564ee7fb52`.
- Authoring record: `evidence/gui-still-preview/RECEIPT.md` and `checks.json` in the local project evidence directory.

Only these exact shader bytes identify this still. If the example changes, generate and verify a new silent capture before changing the match source. An unknown shader has no picture.

## RunePaper / PaperToy app and tray icon

`papertoy.svg` is the RunePaper 3D nested dot-dodecahedron launcher icon: an
outer white-to-silver perspective dodecahedron enclosing a counter-angled Osaka
Jade inner dodecahedron over a dark rounded-square tile.
`papertoy-symbolic.svg` is the matching A-24 pure-white transparent
dot-dodecahedron mark (20 vertices + 30 edge midpoints) tuned for 24×24
symbolic panels. The desktop package installs both SVGs under
`share/icons/hicolor/scalable/apps/`.

The tray sends the symbolic mark directly as a transparent white 24×24 pixmap
(`papertoy-tray.png`) while paused, idle, or in Quiet mode, and smoothly spins
through 32 matching A-24 white-on-transparent frames at 8 FPS while wallpaper
playback is active. Panels do not need the app's icon theme on their search
path, and panels with tray recoloring can use each frame's alpha mask.
Regenerate the static resting PNG from `papertoy-symbolic.svg`:

```sh
resvg -w 24 -h 24 papertoy-symbolic.svg papertoy-tray.png
```
