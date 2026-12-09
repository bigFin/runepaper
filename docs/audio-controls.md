# Audio controls

**Status: proposed after PaperToy parity.** Preserve the existing **Off**,
**System playback**, **Shader only**, and **Soft Glow** choices in the port
before adding more controls.

## Defaults, overrides, and Apply

Global wallpaper audio defaults start **Off**. An individual Library item
can override supported settings; each unset value inherits the matching
global default. Reset to defaults removes the override rather than copying
the current global values. A different engine or effect may offer a
different set of controls.

Editing a slider, previewing, or browsing does not start capture or change
the wallpaper. On **Apply**, save the resolved settings with the confirmed
wallpaper, so Restore and Retry use the same settings even if defaults or
Library preferences change later. Quiet stops managed capture and does not
start it again when switched off. This wallpaper policy does not turn on
audio for the screensaver or still export.

## What engines expose

The [engine interface](engine-interface.md) should let an engine report the
controls it actually supports, with stable IDs and their types, defaults,
and ranges or choices. RunePaper presents them and remembers the user's
choices; the engine validates and implements them. System playback is not
the microphone. The first version only needs system playback and does not
assume a shared audio capture service.

PaperToy already has CLI controls for audio-driven time and visual strength.
Its desktop Soft Glow recipe has a fixed strength; that particular slider
needs renderer support, not just a widget. A video engine can report no
audio response, or later offer a cheap live effect over a baked loop. That
effect is distinct from audio changing the original shader's geometry or
motion.

## Acceptance when implemented

Using two Library items, verify inherited defaults, an item override, and
Reset to defaults. Change the defaults after Apply, then verify Restore
and Retry use the original resolved values. Check that capture starts only
after explicit Apply, Quiet stops it, and an engine without audio features
does not offer unsupported controls.
