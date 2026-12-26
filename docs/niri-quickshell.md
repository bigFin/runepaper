# RunePaper controls for Niri, Waybar, and Quickshell

Start RunePaper in your Wayland session, either by opening Settings or by
starting `papertoy-desktop --tray-only`. Ensure `runepaper-ctl` is on `PATH`.
None of these commands can turn off Quiet mode or grant microphone consent.

## Niri hotkeys

Add these to `~/.config/niri/config.kdl`. If you already have a `binds` block,
copy the entries into it. Replace `Evening desk` with an exact Saved Scene name.

```kdl
binds {
    Mod+Shift+Right { spawn "runepaper-ctl" "next"; }
    Mod+Shift+Left { spawn "runepaper-ctl" "prev"; }
    Mod+Alt+C { spawn "runepaper-ctl" "color-roll"; }
    Mod+Alt+Shift+C { spawn "runepaper-ctl" "color-undo"; }
    Mod+Alt+R { spawn "runepaper-ctl" "remash"; }
    Mod+Alt+U { spawn "runepaper-ctl" "undo"; }
    Mod+Alt+Space { spawn "runepaper-ctl" "toggle-pause"; }
    Mod+Alt+S { spawn "runepaper-ctl" "scene" "Evening desk"; }
}
```

## Waybar

Add `custom/runepaper` to a module list, then add the following module.
It uses `jq` to translate the JSON into Waybar's fields.

```json
{
  "custom/runepaper": {
    "exec": "runepaper-ctl status --json 2>/dev/null | jq -c '{text: (if .quiet == \"on\" then \"Quiet\" elif .quiet == \"unavailable\" then \"Quiet unavailable\" elif .running then \"Wallpaper on\" else \"Wallpaper off\" end), class: .playback, tooltip: (.performance_status // \"RunePaper\")}'",
    "return-type": "json",
    "interval": 2,
    "on-click": "runepaper-ctl toggle-pause"
  }
}
```

## Quickshell

This standalone `shell.qml` adds a small top panel. In an existing shell, move
the `Process` and `Timer` into your panel and bind its label to `wallpaper.label`.

```qml
import QtQuick
import Quickshell
import Quickshell.Io

ShellRoot {
    PanelWindow {
        id: wallpaper
        anchors { top: true }
        implicitWidth: 180
        implicitHeight: 28
        property string label: "RunePaper unavailable"

        Process {
            id: status
            command: ["runepaper-ctl", "status", "--json"]
            stdout: StdioCollector {
                onStreamFinished: {
                    try {
                        const s = JSON.parse(text);
                        wallpaper.label = s.quiet === "on" ? "Quiet" :
                            s.quiet === "unavailable" ? "Quiet unavailable" :
                            s.running ? "Wallpaper on" : "Wallpaper off";
                    } catch (e) {
                        wallpaper.label = "RunePaper unavailable";
                    }
                }
            }
        }
        Timer {
            interval: 2000
            running: true
            repeat: true
            triggeredOnStart: true
            onTriggered: if (!status.running) status.running = true
        }
        Text { anchors.centerIn: parent; text: wallpaper.label }
    }
}
```

## Performance Bridge

Open **App Settings** and scroll to **Performance Bridge**. OSC and RawMIDI are off by
default. OSC listens only on `127.0.0.1`, default port `41921`, and any local
process can send to it. Choose a port from 1024 to 65535 that no active beat
clock uses. Send OSC 1.0 messages of up to 4096 bytes, with exact type tags.
Immediate bundles are supported; scheduled bundles are rejected. A trigger
uses an empty argument list (the type-tag string is `,`). Knobs are
coalesced at up to 25 updates per second and affect live playback only.

| OSC address | Argument |
| --- | --- |
| `/runepaper/drop/weight`, `/runepaper/drop/bloom` | Float 0 to 1 |
| `/runepaper/drop/speed` | Float 0.25 to 3 |
| `/runepaper/drop/kaleido` | Integer or float, snapped to 1 (off), 2, 4, or 6 |
| `/runepaper/drop/color_roll` | None, signed 32-bit (`i`) or 64-bit (`h`) seed |
| `/runepaper/drop/color_undo`, `/runepaper/drop/remash`, `/runepaper/drop/undo` | None |
| `/runepaper/paperx/pulse`, `/runepaper/paperx/glow`, `/runepaper/paperx/vignette` | Float 0 to 1 |
| `/runepaper/pipes/pulse` | Float 0 to 2 |
| `/runepaper/pipes/speed` | Float 0.25 to 4 |
| `/runepaper/scene` | String, exact Saved Scene name |
| `/runepaper/next`, `/runepaper/prev` | None |
| `/runepaper/pause`, `/runepaper/resume`, `/runepaper/toggle_pause` | None |

Enable RawMIDI discovery, then select a device. RunePaper opens only the
chosen ALSA RawMIDI character device for read, using your existing device
permissions. Refresh MIDI Devices after reconnecting. All MIDI channels use
the same map. Note-Off and zero-velocity Note-On do not trigger actions.

| MIDI input | Action |
| --- | --- |
| CC 20, 21, 22, 23 | Drop weight, bloom, speed, kaleido |
| CC 24, 25, 26 | PaperX pulse, glow, vignette |
| CC 27, 28 | Pipes pulse, speed |
| Notes 36, 37, 38 | Next, Prev, Toggle Pause |
| Notes 39, 40, 41, 42 | Color Roll, Color Undo, Remash, Undo |
| Notes 43, 44 | Pause, Resume |

## Auto-Scene rules

Choose a Saved Scene for music, idle, or both to opt in. Rules use the running
PaperToy renderer's existing `PAPERBEAT/1` telemetry, not a second UDP socket
or a media-player poll. A locked, playing clock triggers the active rule.
After playback has been seen, a stopped or expired clock triggers the idle
rule after the configured cooldown (default 5 seconds, accepted 2 to 300).
Missing telemetry is not treated as stopped. Keep the beat clock enabled on
PaperToy in both scenes if you want automatic switching in both directions.
Rules do not apply scenes during Quiet and refuse scenes that require a new
microphone confirmation. Clear both rules to turn Auto-Scene off.
