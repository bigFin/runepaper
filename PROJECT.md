# RunePaper project hub

**Objective:** Move the existing Rune desktop app into RunePaper, prove it
works with a pinned PaperToy renderer, and then leave the PaperToy fork's
`master` focused on its CLI and rendering interfaces. Preserve the old GUI
on a PaperToy branch for recovery and reference.

**Current step: coordinate the attended M3 consumer trial.** M1 and M2
passed locally with the committed PaperToy renderer pin (`718bf7a`),
including hardware-assisted Live preview on AMD Radeon hardware, desktop
authoring and screensaver journeys, all eight lifecycle conformance rows,
and separate package and data rollback. `papertoy-screensaver` now checks
the per-display controller session lock before starting an overlay, and
the Home Manager `papertoy-tray.service` uses `Restart=on-failure` so an
explicit Quit stays closed while an unexpected crash recovers cleanly.
No live cutover or PaperToy retirement has happened. See the
[migration plan](docs/papertoy-migration.md#m3--switch-consumers).

## Read only what you need

| Question | Document |
| --- | --- |
| What should a user be able to do? | [Product spec](SPEC.md) |
| How does RunePaper talk to an engine? | [Engine interface draft](docs/engine-interface.md) |
| What happens when Apply, Quiet, or a display loss interrupts playback? | [Apply and recovery](docs/engine-lifecycle.md) |
| How do audio defaults, per-item settings, and sliders work? | [Audio controls](docs/audio-controls.md) |
| What do we need to prove about Pipes, Gemmarium, or baked video? | [Rendering experiments](docs/rendering-experiments.md) |
| How do we move the app and get PaperToy `master` back to renderer-only? | [PaperToy migration](docs/papertoy-migration.md) |

## Progress

This is the only migration status checklist. The migration plan owns the
acceptance criteria; the other specs own behavior.

| Milestone | Status | What remains |
| --- | --- | --- |
| [M1 — Extract and build](docs/papertoy-migration.md#m1--extract-and-build) | **Passed locally** | Committed renderer pin, installed preview and Apply, sandbox checks, and hardware Live/software fallback. |
| [M2 — Prove parity and rollback](docs/papertoy-migration.md#m2--prove-parity-and-rollback) | **Passed locally** | Pinned installed package passed desktop journeys, lifecycle fault checks, separate package/data rollback, and tray-gated screensaver + `Restart=on-failure` checks. Fresh Idle exposes Apply rather than Resume (controller-tested only). |
| [M3 — Switch consumers](docs/papertoy-migration.md#m3--switch-consumers) | **Ready for attended trial** | Migrate explicit package and service consumers together; build from the committed lock and test the target's actual renderer binary before attended sign-in and rollback. |
| [M4 — Retire the GUI from PaperToy master](docs/papertoy-migration.md#m4--retire-the-gui-from-papertoy-master) | Waiting on M3 | Preserve the legacy desktop branch and verify renderer-only outputs and RunePaper's adapter before moving `master` forward. |

Completed planning: the repository exists, the product boundary and initial
engine contract are documented, and the published rollback baseline and
local source candidate have been identified. The prior packaged tests
qualify **PaperToy Desktop**, not the extracted RunePaper package.
Independent synthetic dogfooding refined the Apply and recovery rules,
including the delayed-writer barrier and the difference between a parked
Apply and a lost output. The final model passed 19 checks. It did not run
PaperToy or satisfy any migration gate.

Installed bring-up at `4150126` used the published PaperToy `audio`
renderer at `411e461`. The locked Rust suites passed (109 companion
and 19 profile-store tests). The disposable install passed cold Settings,
legacy and managed tray startup, explicit Apply, and reopening Settings
without interrupting playback. The sandbox isolation, software preview
fallback, and still export checks passed. The stock renderer failed both
preview and Apply for valid GLSL without a final newline; failed Apply
preserved the previous wallpaper. The verification sandbox selected software
rendering despite seeing the NVIDIA render node, so hardware Live remains
unverified for the extracted package. This is not M2 parity or a switch
of any live consumer.

The local pairing of RunePaper `4150126` and PaperToy `718bf7a`
passed the no-final-newline checks in installed sandboxed Still and Live
preview and in managed wallpaper Apply. Apply saved the exact source
bytes; a later invalid Apply kept the running wallpaper. Quiet stopped
wallpaper and capture, and turning it off restarted neither. The
PaperToy commit is the published baseline plus the newline fix only.
These initial checks used a local input override. Software Live here
does not qualify the hardware path.

An isolated switch from PaperToy `411e461` to the local RunePaper
pairing, then back, verified the running controller and renderer at
each stage. Package rollback left writable data alone. Restoring the old
data separately recovered the Library, added folder, login entry,
metadata and screensaver source association; the old app could play
again with its original settings. The renderer passed the private
screensaver handoff matrix. Failed or cancelled still export preserved
the previous PNG, profile and wallpaper process. The lifecycle fault
matrix, real sign-in and physical displays are not qualified by these
results.

The lifecycle review found two first fixes: compare the entire prior
profile under the store lock, and keep the playback controller responsive
while one tracked save is outstanding. The held-save Quiet regression
now fails for the expected reason: the owned mock renderer stays alive
with the writer held before rename and stops only after release. The
whole-profile guard landed at `e1d54df`: same-revision source and settings
changes conflict under the store lock, and a stale parked Retry cannot
launch. The locked suites passed (20 store and 111 companion tests).
With the tracked writer at `ec6298f`, held-save tests passed for both
in-place and replacement Apply. Quiet and shutdown reaped the owned
renderer before the write settled; a revoked attempt could not finalize,
confirm or restart playback. The companion suite passed 118 tests.
The exact installed build also passed Apply, output-loss Retry, Quiet,
and native tray Quit with a real private PipeWire recorder. Quit reaped
the controller, renderer and recorder and preserved the profile. No save
was held in that installed run; the blocked-save recorder and Quit
behavior remain unverified.
Two additional mock regressions reproduced shared-profile gaps: a peer
could launch before the writer settled, and a draft-only reinspection
could let a later Resume use an unrelated record. The shared playback
gate at `958e597` blocks a cooperating peer before launch and remains
held if Quit leaves the writer outstanding. Both cases passed repeat
mock regressions; the companion suite passed 122 tests. Older controllers
do not honor the gate and must be stopped before switching packages.
Recovery at `7e1bdb3` now records the exact prior and candidate identities
before writing. A third record stays blocked across Retry, Resume and a
fresh controller. Mock tests covered forced exit on both sides of profile
replacement. Recovery currently needs an exact backup if neither identity
matches. At `e502a4c`, mock tests verified that reinspection does not
start playback even when a known audio-enabled profile returns; discovery
of a conflict also stops the detecting controller's owned renderer.
Ordinary output-loss Retry still plays the confirmed wallpaper. The
companion suite passed 129 tests. At `443e1e5`, the offline archive-and-reset
command keeps conflicting files private and recoverable without starting
playback. It requires all controllers and writers for the profile to be
stopped. Seven focused tests and the headless compiled command passed;
the companion suite passed 136 tests. The integrated `443e1e5` package
passed installed archive, playback, tray Quit and rollback with a
test-only Nix umask adjustment. The unmodified build exposed six tests
that relied on ambient permissions. The stock package at `2937977` passed
without the adjustment (136 companion tests). The exact installed output
passed the offline archive command, Apply, output-loss Retry, Quiet, native
tray Quit, the software helper checks and separate package/data rollback.
That package used the local PaperToy override. The one-file renderer fix
was then published to the fork's `master` at `718bf7a`. RunePaper now
follows that branch when updating the input and locks the exact commit
at `3cbd66b`. The installed build and replay passed without overrides.
It produced the same desktop derivation and verified all 227 closure
paths and NAR hashes against the prior exact installed artifact. The
replay exercised missing-newline preview and Apply, failed Apply,
output-loss Retry, Quiet, and tray Quit. Target hardware later passed
packaged Radeon hardware Live and no-device software fallback with
identical fixture pixels, and private Wayland verification passed the
remaining M2 desktop journeys (Library authoring and previews, explicit
still export and cancellation, integrated Quiet with a standalone
sentinel, unexpected renderer exit and write-free Retry, and two-output
screensaver handoff) plus all eight lifecycle conformance rows across 19
installed-binary runs. A follow-up update added the lock-free
`F_OFD_GETLK` controller check to `papertoy-screensaver` (hardened
against malformed runtime/lock paths), switched `papertoy-tray.service`
to `Restart=on-failure` (`RestartSec=2s`, `StartLimitBurst=5` per `60s`),
and added `bin/papertoy-recover-wallpaper` to `tests/desktop-package.py`.
The built `.#desktop` package passed all 139 locked companion tests
(1 ignored), 20 profile-store tests, `tests/home-manager.nix`, unmodified
`tests/desktop-package.py --with-tray`, and private Wayland plus
`systemd-run --user` crash-recovery and tray-Quit checks. Live sign-in,
physical presentation, and live rollback remain pending an attended trial.
In a separate instrumented package based on `958e597`, peer tray Quiet
stopped the real renderer and PipeWire recorder while the write was
still held. Leaving Quiet and releasing the write did not restart either.
Native tray Quit stopped playback and preserved the prior record with the
write unreleased; the harness collected the exited children, which does
not prove the app collected them before exit. Dropping the test channel
without release restored the previous wallpaper and capture. These are
installed fixture results at `958e597`, not a re-test of the newer
recovery code or a physical display.

Audio knobs, retained-mesh Pipes, native shader import, and baked video are
separate follow-up work. None blocks the PaperToy-only parity port.

## How to update this hub

Start here, then open the relevant spec. Keep one active migration
milestone. When a check passes, record the tested revision or package, the
check, and what it did not prove. Put changes to product behavior in the
appropriate spec rather than duplicating them here. Passing a local gate
does not authorize publishing, changing a live profile, or removing the old
GUI.
