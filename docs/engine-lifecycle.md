# Apply and recovery

**Status: internal behavioral contract, not a wire protocol.** The
[engine interface](engine-interface.md) describes what an adapter reports.
RunePaper owns profile writes, user authorization, and recovery. The
PaperToy adapter keeps the existing renderer protocol. Where this document
strengthens the old implementation, the port must prove the new behavior.

## What counts as applied

Serialize Apply per profile. Record the expected prior record (which may
be absent) and the candidate's exact content and resolved settings. The
store must compare the complete prior record as part of the guarded
replacement, not just check the revision before handing off a write.
A different record at the same revision is a conflict. This guarantee is
for writers using the same store contract; it does not claim to exclude
an external write that bypasses the lock. PaperToy's existing
revision-only check is not proof of this stronger guard. Accept
a request reply only for the current playback generation, owned instance,
request, and phase. An unsolicited exit or output loss is a separate event
from a reply; it must identify the still-current instance and applicable
target or group. The adapter can supply this identity without changing
the renderer protocol. Ignoring a stale reply is not enough if its command
can still change output: stop or otherwise fence the retired instance.

- **In-place trial:** candidate pixels can be visible before saving. Save
  the profile after the trial is ready, then ask the engine to finalize.
  Only acknowledge running confirmation once save and finalization both
  succeeded and the instance is still current.
- **Replacement:** a startup-only setting can require stopping the old
  process first. A visible gap is allowed. Complete Apply once the new
  instance is ready at the declared scope and the profile save succeeds.
  No finalization command is required. Don't promise the old playhead or
  simulation state if recovery needs a fresh process.
- **Definite failure before profile replacement:** keep the prior saved
  record. Roll back an in-place trial if playback is still permitted;
  otherwise stop it. Stop a failed replacement. Relaunch the old snapshot
  only if the adapter promises that recovery and the current policy
  permits it; otherwise offer explicit recovery.

## When the result is uncertain

- **Save succeeded but final acknowledgment is missing:** report
  **Saved; playback unconfirmed**. Stop the unverified instance and its
  recorder. Do not roll back the saved profile, write it again, or resend
  FINALIZE to a fresh child. Explicit Retry may launch the reconciled
  snapshot. The rule is the same whether FINALIZE ran or never arrived.
- **Save outcome is uncertain:** stop the unverified instance and wait
  until the writer can no longer replace the profile. A completed writer
  or verified cancellation can establish that boundary; a timeout,
  cancellation request, or newly visible file cannot. Read back the
  complete record by exact bytes or equality of all canonical fields,
  including revision, content, and resolved settings. Distinguish the old
  record, this attempt's candidate, and a third or unreadable record. A
  match identifies recovery inputs; it does not prove who wrote them or
  that the write would survive power loss. Do not save again. If neither
  record is proven, show the conflict, keep playback stopped, and allow
  reinspection or explicit selection of a known-good record.
- **Quiet during Apply:** observing Quiet revokes playback permission for
  superseded work, even across an on→off cycle. Use a retained policy
  generation or equivalent reliable history so a delayed check can
  detect a cycle that it missed; reading the current boolean is not enough.
  Stop owned activity
  independently of the save settling. Do not issue a new save for that
  Apply. An already-issued write may land; use its result only to
  reconcile storage, never to start playback, finalize, or report the
  candidate as running. Block new writes and playback Retry for that
  profile until the writer settles and the record is resolved. A timeout
  does not prove that the writer stopped. Turning Quiet off never resumes
  wallpaper or capture.

The controller owns the renderer while one wallpaper save runs on a separate
thread. It observes Quiet and renderer loss during the save; queued work is
not started until settlement and readback, when needed. On controller shutdown,
it stops playback before leaving any blocked filesystem call to finish or die
with the process. Shutdown is not a guarantee that an outstanding save aborted.

### The per-profile playback gate

Cooperating RunePaper controllers use an exclusive, nonblocking advisory lock
on `.playback-transaction.lock` in the private profile directory. This is a
stable, user-owned mode `0600` file, not a store record. RunePaper does not
replace or unlink it. Do not remove it or replace the profile directory while
any controller or writer may still be using that profile. The lock is held by
an open file, not by the presence of the file on disk.

After the Quiet policy check, the controller takes the gate before Apply
validation, playback Retry (including a parked Apply), Resume, or restore.
It keeps the gate through save settlement, any renderer decision, and required
readback. A writer left running by Quit keeps the gate until its store call
returns. A peer that finds the gate busy reports contention without launching
or queuing the rejected request. Draft-only reads, Pause, Quiet, and stopping
the controller do not take the gate. The gate serializes transactions; it
does not reserve a profile for an already-running wallpaper.

The gate does not change `launcher.toml` or its existing directory lock. It
does not fence older controllers or other tools that ignore it; use the
[cutover procedure](papertoy-migration.md#m3--switch-consumers) instead of
running old and new wallpaper controllers against one profile.

### Recovering an interrupted save

Before starting the store write, the writer durably publishes a separate
private `.playback-recovery` record while holding the playback gate. It records
versioned identities of the complete prior and candidate records, including
their revisions, exact shader bytes and resolved settings, without copying
shader content into the recovery file. The writer syncs the staged record and
the profile directory before it can replace `launcher.toml`.

If the controller exits, the writer is lost, Quiet revokes the transaction,
or the result is otherwise uncertain, the record remains for the next
cooperating controller. Once the gate is available, only an exact match for
one of the recorded inputs permits playback. A third record, an unreadable
profile, or an invalid recovery record blocks starting wallpaper and capture.
Retry rechecks but does not erase the record. Nor does opening Settings or
resuming a matching saved record. A normal, acknowledged Apply on a matching
record can retire the witness after settlement. If a new write definitively
fails before replacement and there was no earlier witness, it can retire its
own witness after the renderer handles the failure.

This slice cannot adopt a third record, even through a newly chosen Library
Apply. Recover by restoring an exact known prior or candidate profile from a
backup while the controllers and writers are stopped, then reinspect and
explicitly start playback. If neither record is available or the witness is
unreadable, use the offline reset below instead of removing or editing the
witness by hand. This applies to cooperating controllers, not tools that
ignore the gate or alter the profile directory during use.

### Archive and reset offline

1. Identify the exact profile directory. Disable automatic starts for that
   profile, quit every current and legacy controller using it on every display,
   and verify their managed wallpaper renderers, recorders, and writers have
   exited. Keep them stopped until this command finishes. The command tries
   both the playback gate and legacy store lock without waiting. These locks
   detect active cooperating transactions; they cannot exclude idle or legacy
   controllers. Confirming offline use attests to this precondition.
2. Run `papertoy-recover-wallpaper --profile-dir /absolute/profile/path --confirm-offline`.
   Use the real path, not a symlink, and an existing private directory. The
   command can initialize the stable gate if an older profile has none. It
   copies the exact bytes of existing `launcher.toml` and `.playback-recovery`
   into a new private `wallpaper-archive-*` directory in the profile. Missing
   files are not invented; malformed contents are archived as-is. Links and
   other unsafe entries are rejected. The archive is synced before any active
   file is removed; the command syncs wallpaper absence before clearing the
   active recovery record. It does not start wallpaper or audio. It leaves
   the profile directory, existing gate, Quiet, Library, and screensaver alone.
3. Keep the printed archive path. If interrupted, leave controllers stopped
   until you inspect the active entries and the archive. If neither active
   entry changed, you can retry. If only the recovery record remains, the
   earlier archive holds the previous wallpaper and witness; a retry will
   archive the remaining witness separately. A `.wallpaper-archive-staging-*`
   directory is not a completed archive. Do not copy a third or malformed
   record back as a trusted profile. After a completed reset, open Settings
   and choose a new input explicitly; the command does not change Quiet mode.

## Waiting is not loss

At startup, a structured **waiting for output** event can park the exact
candidate for explicit Retry. Reconnect alone changes nothing. Retry may
use the parked snapshot only while it remains current, the expected
saved record still matches, and playback is permitted. It continues the
user's original **Apply**, not temporary playback: run the readiness and
save steps for that operation, plus finalization only if that adapter
requires it. A launch on Retry does not count as a save. If the target is
still missing, keep the same snapshot parked without writing. A newer
Apply, a conflicting saved record, or a Quiet transition clears the parked
candidate. Never reopen its edited source file.

**Output lost** clears the trial, even if it arrives during startup.
Retry then uses the proven saved record; it does not replay the candidate.
If no saved record is available, leave playback stopped and ask for a new
Apply. If loss arrives during a write, reconcile storage separately and
do not report the lost target's playback as confirmed. Treat a broken
pipe as a transport failure unless there is a structured loss event;
do not park or retry a candidate based on the pipe error alone.

## Conformance cases

Run these against the adapter and the installed package during
[migration parity](papertoy-migration.md#m2--prove-parity-and-rollback).
Report profile writes and exact saved inputs, owned renderer and capture
state, and visible output separately.

| Case | Required result |
| --- | --- |
| An in-place trial hits a revision conflict | No new profile write. Roll back the trial if still permitted and supported; otherwise stop it. Do not adopt a third writer's record as a side effect. |
| FINALIZE runs but its reply is lost, or never runs | One confirmed save; playback unconfirmed; no orphan child or recorder. |
| A launch-only setting replaces the PaperToy child | Readiness and one successful save complete Apply without FINALIZE. |
| A write is issued, Quiet goes on then off, and the write settles late | Owned activity stops before settlement. No automatic finalize or restart. New Apply and playback Retry cannot start before settlement; a timeout alone does not unblock them. |
| A cooperating peer submits playback work while the first controller's writer or renderer decision is outstanding | The peer reports contention without starting or queuing playback. This still holds after the first controller quits while its writer is outstanding. |
| An uncertain write reveals an unrelated record with the same revision | Report unresolved recovery. Retry, Resume, and Apply cannot start playback or capture on the affected profile, including from a fresh controller. A proven prior or candidate may be resumed explicitly without clearing the witness. |
| The writer process dies before or after replacing the profile | After the gate releases, a fresh controller admits the corresponding exact prior or candidate only. It does not adopt an unrelated same-revision record. |
| Apply B while saved A exists, then change B on disk | Startup waiting does not write. Explicit Retry, with A still the expected saved record, applies the original parked B and saves it once after readiness. Startup loss plus Retry uses saved A without rewriting it. Quiet on→off or a conflicting saved record clears parked B. |
