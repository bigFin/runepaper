# RunePaper engine interface — draft

This describes what RunePaper needs from an engine, not a public plugin
standard or a new protocol for the PaperToy renderer. Start with an internal
adapter for PaperToy's existing commands and events. Try the same interface
with a second engine before committing to an external wire format.

## Who does what

- RunePaper owns the Library, confirmed settings, display selection, and the
  policy for Apply, Pause, Resume, and Quiet mode. A Library item identifies
  its engine and content type. The host passes an exact content snapshot or a
  bounded resource handle, not permission to scan the Library.
- The engine owns rendering, any simulation state, and the resources it needs
  for its output. It receives a playback purpose, display targets, and render
  preferences. It reports what it actually supports rather than silently
  substituting another capability.
- The idle manager decides when a screensaver can run. The screen locker
  handles authentication. Still export is an explicit, separately cancellable
  request; it never runs as part of locking the session.

## Minimum behavior

| Operation | What the host needs to know |
| --- | --- |
| Identify | Engine ID and version, compatible interface version, accepted content types, and supported operations. A pinned adapter may supply this without a new engine handshake. |
| Start | Which request and playback instance started, and whether it failed or reached readiness for the selected group or specific targets. A process ID alone is not readiness. Never turn a group-ready event into invented individual events. |
| Apply | Distinguish candidate output, the confirmed profile revision on disk, and the engine acknowledging finalization. A candidate frame alone is not a committed change. |
| Pause, resume, stop | Which owned instance or display changed state, and whether the request completed, failed, or timed out. An unsupported operation must be explicit. |
| Observe | Output loss, failure, and process exit. Replies from an old request or instance must not update newer state. |

Live editing, preview, still export, per-display pause, and state retention
are capabilities, not requirements for every engine. Advertise group and
per-display pause separately, and say whether resume retains state. An
unsupported Pause does not silently mean Stop. RunePaper still needs to
be able to stop the processes it owns if an adapter stops responding.
Quiet mode must not touch standalone renderers.

For screensaver handoff, coverage is per display: the overlay has submitted
its first frame and the compositor has processed it. That is not proof of
physical presentation. PaperToy coordinates coverage internally between
renderers, even without Settings running; it does not need to send a host
event for each display. Suppress only managed wallpaper on covered displays
and resume the same wallpaper when coverage ends. If coverage cannot be
established, keep the wallpaper drawing. If an engine can only pause
the whole group, only do that when every display in the group is covered.

## First adapter: PaperToy

Keep the existing controller as the transaction owner. Pair it with the
pinned renderer and sandbox helper. This mapping is the first internal
contract, not a new wire protocol. See [Apply and recovery](engine-lifecycle.md)
for ambiguous saves, Quiet races, and the difference between waiting for
a display and losing an output.

| Case | Existing behavior to preserve | Conformance check |
| --- | --- | --- |
| Launch and resources | The adapter launches its owned child with private pipes, sends the exact startup shader snapshot, and bounds managed shader input to 1 MiB. Preview and still export use the installed sandbox helper. | Identify the installed child and helper. Check valid and oversized input, helper isolation, and both GPU Live and software fallback. |
| Readiness and coverage | The managed renderer reports group readiness. Screensaver handoff uses separate per-output claims. | Kill an overlay before its first frame; verify wallpaper keeps drawing. Then cover one display, overlap two overlays, lose the last claim, and verify recovery without affecting uncovered displays or standalone renderers. |
| Apply succeeds | A same-instance swap is provisional. The controller saves the profile revision before asking the renderer to finalize. A launch-only setting can require replacing the owned child. | Check the confirmed bytes and revision, the running output, and the final acknowledgment separately. |
| Apply is interrupted | The host reconciles storage and playback independently. Do not save twice or blindly roll back. | Run the [recovery cases](engine-lifecycle.md#conformance-cases) and check exact bytes, write count, and owned cleanup. |

## Standards boundary

- Keep PaperToy's private binary pipe protocol for the extraction. An mpv
  adapter could use [mpv's JSON IPC](https://mpv.io/manual/stable/#json-ipc)
  for video without making it the RunePaper contract.
- If a second engine needs a shared external protocol, consider
  [JSON-RPC 2.0](https://www.jsonrpc.org/specification) over private pipes,
  with explicit framing and message limits and versioned
  [JSON Schema](https://json-schema.org/draft/2020-12) payloads. JSON-RPC
  does not define readiness, ownership, or commit semantics. Keep bulk
  frames and assets outside control messages.
- [D-Bus](https://dbus.freedesktop.org/doc/dbus-specification.html) is a
  possible later fit for discovery or activation of independent desktop
  services. [Wayland layer-shell](https://wayland.app/protocols/wlr-layer-shell-unstable-v1)
  is about placement at the compositor. [ISF](https://docs.isf.video/ref_multipass)
  is a shader content format. None replaces this behavior contract.

## Migration gates

PaperToy's existing managed renderer and packaged sandbox helpers are the
first compatibility baseline. Keep their protocol and flags unchanged
during extraction. Keep the existing launchers, profile paths and tray-only
startup intact until the separate RunePaper package passes an upgrade and
rollback rehearsal with a disposable profile. A package rollback does not
restore writable profile data.

The second engine should exercise capabilities PaperToy does not currently
need, such as state that survives a display resize. Do not require native
executable plugins, define a manifest, or pick a WebView to exercise this
interface.
