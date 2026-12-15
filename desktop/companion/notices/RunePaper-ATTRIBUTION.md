# RunePaper source and asset attribution

RunePaper is derived from PaperToy (copyright © 2025 sin-ack and subsequent
PaperToy contributors), under GPL-3.0-only. See the included GPL text
(`LICENSE` in source, `PaperToy-GPL-3.0.txt` in the package).

The desktop source was copied from the clean PaperToy fork worktree at
`a32774e79cb21b683ce96fb6be5e00a8e4212ba7`, with the original relative paths
and modes. The RunePaper commit `208bbc1ea67833fc10fafc8462a9503a915c0ab4`
is the exact path allowlist and blob snapshot: the Rust companion and profile
store under `desktop/`, the four desktop files under `nix/`, and the focused
test scripts and their synthetic fixture dependencies under `tests/` and
`spikes/001-desktop-handoff/`. The snapshot contains no PaperToy Git history,
private media, user data, or release automation.

- `desktop/companion/examples/Tidelines.glsl` is an original PaperToy example
  (GPL-3.0-only). It matches PaperToy's `src/tidelines.glsl` at the source
  revision, SHA-256
  `73bdb285fa192348e5c978a1537181940b7add03e02b9ed14635425ee664da72`.
- `desktop/companion/community/` contains five original RunePaper shaders:
  `DriftField.glsl`, `JadeRibbons.glsl`, `RuneDodeca.glsl`, `SolarisRings.glsl`
  and `TideCaustics.glsl` (GPL-3.0-only). These are unchanged from
  `desktop/companion/examples/` at RunePaper revision `137d4b4`. They are
  embedded for offline browsing, not installed as Local library examples.
- `desktop/companion/src/art/` originally carried the imported PaperToy mark
  and regeneration stylesheet (`208bbc1ea67833fc10fafc8462a9503a915c0ab4`).
  RunePaper now replaces that mark with original GPL-3.0-only RunePaper
  dodecahedron artwork (`papertoy.svg`, `papertoy-symbolic.svg`, and the
  24×24 `papertoy-tray.png`) while retaining the compatibility icon IDs and the
  small render of the bundled Tidelines shader used by the app itself. See the
  artwork README in that directory for generation details and the image hash.
  No desktop or user wallpaper captures are included.
- Rune, including its bundled fonts, is pinned to
  `40eb4ae5b79b91c7ac30c35486849e9f1a75995a`. The neighboring MIT, third-party,
  Inter OFL, and IBM Plex Mono OFL notices are carried forward verbatim. The
  desktop package also retains PaperToy's accessibility patch and the fix for
  Rune's font lookup in the vendored crate layout.

RunePaper changed the packaging on 2026-12-09 to use PaperToy's independently
packaged `audio` renderer at `411e4614af11a07c93c6c698f265bd546a15e209`.
That pin is the published bring-up and rollback baseline, not a claim of
unterminated-GLSL parity. The renderer is not vendored in RunePaper.
