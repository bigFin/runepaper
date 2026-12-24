# Last-confirmed launcher profile

`launcher.toml` stores the display target, confirmed engine settings and revision. For GLSL, restore from the exact UTF-8 `shader_source`, **not** from `shader_path`: the file may have changed or disappeared. The store never opens the shader path, checks outputs or compiles shaders. This is not renderer pipeline TOML.

```toml
version = 1
revision = 1

[last_confirmed]
shader_path = "/home/example/shaders/Northern lights.frag"
shader_source = "void main() {}\n"
selected_output = "DP-1"
```

## Schema selection

`load` maps both document versions to `ConfirmedProfile` without rewriting the file.
`save_confirmed` chooses the oldest version that can represent the candidate, even
when replacing a newer document. GLSL with Off or System playback always uses
v1, including non-default brightness, controls, render settings and overrides.
`legacy_glsl()` borrows these engine fields or returns `None`. The current
companion rejects other profiles before playback; storage is not capture consent.

Bundles, microphone modes and 3D Pipes require v2. The display, render and
per-output fields stay under `last_confirmed`. The tagged `engine` table is
`paper-toy` or `pipes`. PaperToy has `brightness`, an `audio` table (`mode`,
`recipe`, `controls`) and `content` tagged `glsl` or `bundle`. The new modes
are `microphone` and `system-and-microphone`. Any enabled mode permits Soft
Glow. Pipes supports display selection and an optional FPS cap only. Its
optional seed is a decimal string so the full unsigned 64-bit range fits:

```toml
version = 2
revision = 2
[last_confirmed]
selected_output = { policy = "all" }
[last_confirmed.render]
fps_cap = 30
[last_confirmed.engine]
kind = "pipes"
theme = "jade"
joints = "mixed"
seed = "18446744073709551615"
```

## Bundle snapshots

Call `install_bundle(dir, bytes)` before confirming a bundle. Store its returned
`BundleRef` in `content.snapshot` alongside `content.origin` (absolute path or
`https://www.shadertoy.com/view/` plus six ASCII letters or digits, at most 4096
UTF-8 bytes total, no NUL). Origin is provenance only. The store treats bundles
as opaque bytes, not as validated renderer input. Profile reads validate the
reference, not blob availability. Use `load_bundle(dir, &snapshot)` for restore
or `verify_bundle` to check without retaining the result. Never reopen origin
as a fallback.

On Linux with `/proc/self/fd`, installation pins the directories and publishes
a synced 0600 file under `bundles/<64 lowercase BLAKE3 hex digits>.ptbundle`
in a private 0700 directory. Publication never replaces an existing file. Reads
and repeated installs check file type, permissions, exact size (1 byte to 80 MiB)
and digest. Missing or corrupt snapshots require explicit recovery. Blob
installation and confirmation are separate: interruption may leave unreferenced
blobs, but does not invalidate the previously confirmed snapshot.

## v1 fields

`brightness` is an optional integer directly in `[last_confirmed]`, not in `render` or a connector override. Missing means 100%; confirming 100% omits it again. Other accepted values are 0–99 and apply uniformly to the selected output(s). Old strict readers reject and preserve a document with this field rather than silently ignoring it. Before downgrading, confirm a reset to 100% using the newer app, or keep a compatible backup. Neither opening Settings nor restoring a saved wallpaper migrates its revision.

`selected_output = "DP-1"` means `DisplayTarget::Named("DP-1")`. Every v1 string remains a literal name, including `"all"` and `"All Displays"`; reading it never rewrites the file. All Displays uses a distinct table: `selected_output = { policy = "all" }` (equivalently, `[last_confirmed.selected_output]` with `policy = "all"`). Unknown policies and extra fields require recovery. Older strict readers preserve All Displays profiles they cannot read. One profile has one shader and one audio mode. Its global render preferences may have sparse per-connector overrides. For example, `[last_confirmed.overrides."DP-1"]` with `fps_cap = 24` changes only this output’s cap. An omitted field inherits the global value; omitting the entire table means no overrides. The same bounds as global render preferences apply. A named selection keeps these assignments on disk but ignores them when launching.

Audio is a launch preference, not stream telemetry. Missing `last_confirmed.audio` means **Off**, including all older profiles; loading does not migrate or rewrite them. **System playback** persists as `audio = "system-playback"` in `[last_confirmed]`. Saving Off omits the field again. Missing `last_confirmed.recipe` means **Shader only**, and saving Shader only omits that field. **Soft Glow** persists as `recipe = "soft-glow"` and requires `audio = "system-playback"`. Unknown modes or recipes, and a recipe paired with Off, require explicit recovery. An older strict reader preserves a file it cannot interpret.

The optional v1 `[last_confirmed.audio_controls]` table records resolved wallpaper
settings, not links to Library preferences. Restore and Retry use this snapshot.
`time_reactive` and `visual_reactive` default to false. `time_strength_percent`
and `visual_strength_percent` range from 0 to 1000 (defaults 135 and 100).
`recipe_strength_percent` ranges from 0 to 100 (default 70). Strength alone
never enables an effect. Off rejects any non-default controls; Shader only
rejects non-default recipe strength. Default controls are omitted on save.

The companion stores wallpaper defaults and sparse per-path overrides in
`audio_preferences.toml`. Saving an override does not change `launcher.toml`
or start capture. Reset removes the path entry. On Apply, the companion
merges each field, resets inactive strengths to their defaults, and submits
the result for confirmation. Without saved global defaults, Settings starts
from the last confirmation, or Off if there is none.

Phase 2 profiles have no render settings and read as **Native / Display rate** without migration or a write. A non-default confirmation can add the following optional table; either field can be omitted independently. Old strict readers reject and preserve a document containing this table rather than dropping settings. Restoring the defaults omits the table again.

```toml
[last_confirmed.render]
resolution = [1280, 720]
fps_cap = 30
```

Dimensions are integer pixels (1–8192 per side, at most 33,177,600 pixels total); the cap is an integer from 1 to 360. Invalid stored values require recovery, not a silent fallback.

Instead of `resolution`, use `render_scale_percent = 75` for Balanced or `render_scale_percent = 50` for Economy. This optional v1 field takes a whole percentage from 25 to 100. PaperToy scales each output independently. A value of 100 explicitly selects native size, even over a fixed or scaled default. Omit both size fields to inherit the active default (native at base scope). Do not set both size fields in the same table. Existing fixed sizes remain Custom. The same rules apply to `render-preferences.toml`. Older strict readers cannot open files containing `render_scale_percent`; keep a compatible backup before downgrading.

## Caller contract

1. `load(&dir) -> Result<Option<SavedProfile>, StoreError>` returns `None` for a missing document, otherwise `SavedProfile { revision: i64, profile: ConfirmedProfile }`. Capture the entire result **before** submitting a candidate. Retain that snapshot and the exact submitted text for the lifetime of the request.
2. Only after the renderer confirms this active request for the selected target (aggregate READY or SWAPPED for All Displays), call `save_confirmed(&dir, saved.as_ref(), &candidate) -> Result<i64, StoreError>`. `None` means “must still be absent”, not an unconditional write. Success returns the new durable revision, starting at 1 and increasing even for identical content. The store does not persist drafts, requests or renderer readiness.
3. `Conflict { expected, actual }` leaves the current file untouched. These fields report revisions for diagnosis; even equal revisions conflict if any decoded field changed, including shader source bytes or settings. Comments and TOML spelling do not affect equality. Reload explicitly; do not attach a fresh snapshot to the stale confirmation. Replacing the winner requires a fresh confirmation. `Busy` means a lock conflict; any retry of the same confirmation must retain its original snapshot.

GLSL requires a nonempty, NUL-free `shader_source` of at most 1 MiB, an absolute NUL-free `shader_path`, and a display target. A named target must be nonblank and NUL-free. The path and connector name are each limited to 4096 UTF-8 bytes. No field is normalized. The serialized document may occupy up to 8 MiB to allow for TOML escaping. Source syntax and output availability are the caller's responsibility.

## Filesystem and recovery contract

- Supply an existing, stable, private directory on a local Linux filesystem supporting advisory locks, atomic rename and directory `fsync`. The caller owns directory creation, XDG resolution and durability of the entry in its parent. All writers must honor the lock; this does not protect against external deletion, replacement of the directory or writers ignoring the contract.
- Lock the directory inode, not `launcher.toml`, which changes on rename. Reads use a shared lock. Saves hold an exclusive lock from existing-document validation and whole-record comparison through directory sync. A conflicting lock returns `Busy` without blocking.
- Unknown versions, malformed or oversized files, unknown fields and non-regular entries require explicit recovery. The unreleased path-only draft lacks the required source and revision; it is not migrated by reopening the shader. Read and save preserve these files. Report the path and error rather than substituting defaults. The maximum `i64` revision remains readable but rejects updates with `RevisionExhausted` rather than wrapping.
- A save writes a private `.launcher-*` file in the directory, syncs its contents, renames it over `launcher.toml`, then syncs the directory. Pre-rename failures leave the original untouched. Abrupt exit may leave an ignored staging file, not a stale lockfile.
- `DurabilityUncertain` means rename succeeded and the new revision is visible, but persistence across power loss is unconfirmed. Reload to reconcile; do not report rollback, retry blindly, or claim durability. Successful syncs do not establish that a physical monitor displayed a frame.

## Verification

Run `cargo fmt --check`, `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings` from this directory (add `--offline` to test and Clippy if dependencies are cached). Tests use real temporary directories and subprocesses for stale confirmations, lock contention and death before rename. The directory-sync failure is injected, not a power-loss test. No compositor, renderer or live settings are used.
Version 3 `launcher.toml` optionally accepts a top-level `[playlist]` table:
`enabled` defaults to `false`, `source` to `"favorites"` (or `"scenes"`), and
`interval_minutes` to `15` (clamped to 1–1440). The table is preserved by
wallpaper saves and is not part of wallpaper recovery identity. Settings saves
its choices to `render-preferences.toml` as a local override, so editing the
playlist works before the first wallpaper Apply without changing recovery state.
