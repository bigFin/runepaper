# Move the desktop from PaperToy to RunePaper

The [project hub](../PROJECT.md) tracks progress. This plan defines what
must pass before each move. RunePaper depends on a pinned PaperToy
renderer; PaperToy must not depend on RunePaper to build or run its CLI.

## M1 — Extract and build

Start from two distinct references:

- **Published rollback baseline:** PaperToy fork `master` at
  [`411e4614`](https://github.com/bigFin/papertoy/commit/411e4614af11a07c93c6c698f265bd546a15e209).
- **Desktop extraction candidate:** local `work/papertoy-shader-authoring`
  at `a32774e79cb21b683ce96fb6be5e00a8e4212ba7`. This is not a
  published release. Do not take files from a dirty desktop checkout.

Copy an allowlisted snapshot, not the entire Git history. Move the Rune
companion and its Rust profile store together with their desktop package,
sandbox wrapper, Home Manager behavior, reviewed examples and assets, and
the desktop test fixtures they need. Keep Zig rendering, managed-renderer
messages, audio processing, and the GLSL compiler and frame producer in
PaperToy. Record original paths, revisions, attribution, license text, and
dependency and font notices. Do not import private shaders, screenshots,
settings, logs, or unrelated release automation.

Keep the existing launcher names, desktop and session identities, profile
locations, and tray-only startup behavior in the first package. Renaming a
session identity can let two controllers start on the same display, not
just change what the window is called. Use the packaged PaperToy `audio`
renderer and keep the sandboxed helper; a direct renderer invocation is
not a substitute for the sandbox.

**Intentional startup change:** the old desktop can restore from a cold
manual launch or an app-owned legacy XDG login entry. RunePaper must not:
both should load the draft without starting wallpaper or capture. Recognize
only the app-owned legacy entry when migrating it; leave hand-edited
entries alone and flag any that still invoke the old desktop. Opening
Settings on an already running controller must leave its wallpaper alone.
Rolling back to the old binary can also bring back its old startup policy.

**Gate:** build the extracted Linux desktop package using its pinned
inputs, run the locked Rust tests, and verify the installed launcher,
renderer, and helper paths without a developer `PATH`. Preserve the pinned
Rune accessibility and vendored-font fixes, native runtime libraries,
formatter and file-browser bindings, and example shader provenance. Test
the installed helper's isolation and its GPU Live and software fallback
paths separately; a valid frame alone does not prove isolation. The
published baseline lacks the fix for
valid GLSL without a final newline. It can be used for initial build
bring-up, but parity requires a renderer that passes both preview and
wallpaper Apply with that input. Prepare that as an isolated PaperToy
renderer change, not a vendored renderer or a broad GUI merge. Publishing
the renderer and repinning RunePaper are separate steps.

## M2 — Prove parity and rollback

Use the installed package in a private Wayland desktop and temporary
profile. Start with copies of an existing profile and confirm that the
new package reads it without rewriting saved state just by opening.

- **Start and edit:** with a saved system-playback profile, test a cold
  manual open, legacy XDG sign-in, and managed tray-only sign-in separately.
  All must remain free of wallpaper and capture until explicit playback.
  Reopen Settings on an already running controller without interrupting
  playback. Test one controller, Library edits and conflict recovery, and
  automatic Live and Still previews without changing the running wallpaper.
- **Apply and recover:** exercise Apply, failed Apply, Restore and Retry
  using exact confirmed bytes, including renderer exit and output loss.
  Use the [Apply and recovery cases](engine-lifecycle.md#conformance-cases)
  for storage and event ordering. Test Quiet with managed wallpaper,
  capture, previews, and the idle overlay. It must not touch standalone
  rendering.
- **Screen boundaries:** verify independent wallpaper and screensaver
  defaults, partial-display handoff and recovery, and explicit still
  export. Cancellation or failure must preserve the previous PNG.
- **Rollback:** use the actual old and new installed packages; they may
  intentionally share a renderer. Do not reuse the historical upgrade
  test's expectations for old CLI arguments, schema rejection, or
  automatic restore. Back up profile and Library files, added folders,
  relevant login state, and file metadata, including the screensaver's
  extended attribute that associates it with its Library source. Preserve
  the new state before restoring the old copy. Stop the new controller,
  restore the prior package and, separately, restore profile data. Verify
  the old app works and the screensaver still resolves its preferences.

Keep receipts for the exact packages, not just a source commit or a unit
test result. These checks do not establish physical-display behavior or
authorize a live switch.

## M3 — Switch consumers

Find the actual consumers of PaperToy's desktop package, Home Manager
module, profile wrapper, idle launcher, and bundled examples. A package
alias alone cannot fix a consumer that reads an example from a raw source
path. Keep standalone renderer users on the PaperToy input. Update the
desktop, module, and example references together for each consumer.

For Fabric, check the effective lock and generated units rather than
assuming every checkout or host uses the same version. Preserve existing
idle, AC-power, and lock-screen policy. Stage a reversible trial only with
approval, keep the prior package and profile recovery available, and
verify an attended sign-in and the affected display behavior before
calling the switch complete. A Home Manager switch can intentionally keep
the old tray running; verify the active controller and its children, not
just the installed symlinks. Do not use a push to a watched branch as a
shortcut for rollout.

Before an attended trial, build the exact target generation from the
portable lock without input overrides. Record the package and the renderer
binary actually available on the target, not just the Nix store path. If
the target uses a trusted substitute with different bytes, test that
artifact rather than carrying over the other build's result. Do not change
cache trust or overwrite an existing store path to make the builds match.

Before starting RunePaper on an existing profile, disable any old desktop
autostart for that profile, quit the old PaperToy desktop or any RunePaper
build that predates the playback gate, and verify the old controllers have
exited and their managed renderers, recorders, and writers are gone. An old
controller does not honor the new advisory lock, even though both versions
use the same profile format. In addition, an old controller left running
across a `keep-old` switch does not hold the newer OFD session lock, so
the updated `papertoy-screensaver` treats it as closed and skips idle
launches until the old tray is quit and replaced. Do not run both versions
against the profile during the switch. On rollback, likewise quiesce
RunePaper and its writers before starting the old desktop. This step is
for managed desktop playback, not standalone PaperToy renderer users.

## M4 — Retire the GUI from PaperToy master

Prefer a **regular legacy desktop branch in the existing PaperToy fork**
over making another fork. Keep the last supported desktop lineage and
tested references available. Then use a normal forward change on the
user's `master` to retire the duplicated GUI, never a reset or a history
rewrite. Do not change the upstream PaperToy repository.

Before that change, verify the renderer-only builds and publishing jobs
still provide the CLI, audio package, validation, rendering and screensaver
interfaces used by RunePaper. Separate any old desktop package jobs before
removing the desktop output. Verify RunePaper's packaged adapter against
the renderer-only candidate and confirm the intended legacy and rollback
references still build. Do not retire the old output while an active
consumer still expects it. Removal and its publication require a separate
go-ahead after the preceding gates.
