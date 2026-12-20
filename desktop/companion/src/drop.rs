// SPDX-License-Identifier: GPL-3.0-only
//! Optional external paperdrop adapter. Only an authorized live launch can
//! receive audio flags; still exports use synthetic beats in a headless EGL context.
use crate::native::NativeRenderer;
use papertoy_profile_store::{
    AudioMode, ConfirmedProfile, DisplayTarget, DropBlend, DropPreset, DropSettings, Engine,
};
#[cfg(test)]
use std::fs;
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

pub const MISSING: &str = "MilkDrop needs the external paperdrop executable. Install it or configure --drop-renderer, then reopen RunePaper.";
pub const BLENDS: [DropBlend; 7] = [
    DropBlend::Mix,
    DropBlend::Add,
    DropBlend::Screen,
    DropBlend::Multiply,
    DropBlend::Difference,
    DropBlend::LumaKey,
    DropBlend::Wipe,
];
pub const KALEIDOSCOPES: [u8; 4] = [1, 2, 4, 6];

pub fn discover(
    cli: Option<PathBuf>,
    env: Option<PathBuf>,
    path: Option<&OsStr>,
) -> Option<PathBuf> {
    crate::native::discover("paperdrop", cli, env, path)
}

pub(crate) fn blend_name(mode: DropBlend) -> &'static str {
    match mode {
        DropBlend::Mix => "mix",
        DropBlend::Add => "add",
        DropBlend::Screen => "screen",
        DropBlend::Multiply => "multiply",
        DropBlend::Difference => "difference",
        DropBlend::LumaKey => "luma-key",
        DropBlend::Wipe => "wipe",
    }
}

pub fn settings(engine: &Engine) -> io::Result<&DropSettings> {
    match engine {
        Engine::Drop { settings } => Ok(settings),
        _ => Err(io::Error::other("Expected MilkDrop")),
    }
}

// Flags, literal paths, and whether the renderer expects a directory.
fn external_presets(s: &DropSettings) -> impl Iterator<Item = (&'static str, &str, bool)> {
    let deck_a = match &s.preset {
        DropPreset::Bundled {} => None,
        DropPreset::File { path } => Some(("--preset", path.as_str(), false)),
        DropPreset::Directory { path } => Some(("--preset-dir", path.as_str(), true)),
    };
    deck_a
        .into_iter()
        .chain(s.deck_b.as_deref().map(|path| ("--deck-b", path, false)))
}

pub fn has_external_presets(s: &DropSettings) -> bool {
    external_presets(s).next().is_some()
}

// Only the preflight worker touches these paths. The renderer still validates
// on open, since a path can change after this check. Preview uses the bounded
// renderer subprocess directly, not a filesystem call in the preview worker.
pub fn preflight(
    s: &DropSettings,
    cancelled: &AtomicBool,
    mut metadata: impl FnMut(&Path) -> io::Result<std::fs::Metadata>,
) -> io::Result<()> {
    for (_, path, is_dir) in external_presets(s) {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Preset check cancelled",
            ));
        }
        let meta = metadata(Path::new(path))
            .map_err(|e| io::Error::other(format!("Cannot read {path}: {e}")))?;
        if !(if is_dir {
            meta.is_dir()
        } else {
            meta.is_file()
        }) {
            return Err(io::Error::other(format!("Invalid preset location: {path}")));
        }
    }
    Ok(())
}

pub fn style(engine: &Engine) -> io::Result<Vec<String>> {
    let s = settings(engine)?;
    s.validate().map_err(io::Error::other)?;
    let mut args = Vec::new();
    for (flag, path, _) in external_presets(s) {
        args.extend([flag.to_owned(), path.to_owned()]);
    }
    args.extend([
        "--blend-mode".into(),
        blend_name(s.blend_mode).into(),
        "--blend-weight".into(),
        s.blend_weight.to_string(),
        "--kaleidoscope".into(),
        s.kaleidoscope.to_string(),
        "--hue-shift".into(),
        s.hue_shift.to_string(),
        "--saturation".into(),
        s.saturation.to_string(),
        "--brightness".into(),
        s.brightness.to_string(),
        "--preset-duration".into(),
        s.preset_duration.to_string(),
        "--beat-sensitivity".into(),
        s.beat_sensitivity.to_string(),
    ]);
    Ok(args)
}

pub fn args(profile: &ConfirmedProfile, microphone_confirmed: bool) -> io::Result<Vec<String>> {
    profile.validate().map_err(io::Error::other)?;
    let mut args = style(&profile.engine)?;
    if let DisplayTarget::Named(name) = &profile.selected_output {
        if !crate::wire::valid_output(name) {
            return Err(io::Error::other("Expected one literal output name"));
        }
        args.extend(["--output".into(), name.clone()]);
    }
    if let Some(fps) = profile.render.fps_cap {
        args.extend(["--fps".into(), fps.to_string()]);
    }
    let source = match settings(&profile.engine)?.audio {
        AudioMode::Off => None,
        AudioMode::SystemPlayback => Some("desktop"),
        AudioMode::Microphone if microphone_confirmed => Some("mic"),
        _ => return Err(io::Error::other("Microphone needs a new confirmation")),
    };
    if let Some(source) = source {
        args.extend(["--audio".into(), "--audio-source".into(), source.into()]);
    }
    Ok(args)
}

pub struct DropRenderer {
    pub native: NativeRenderer,
    pub audio: AudioMode,
}
impl DropRenderer {
    pub fn start(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
        microphone_confirmed: bool,
    ) -> io::Result<Option<Self>> {
        let audio = settings(&profile.engine)?.audio;
        NativeRenderer::start(
            "MilkDrop",
            bin,
            args(profile, microphone_confirmed)?,
            profile.selected_output.clone(),
            stop,
            guard,
            Duration::from_secs(8),
        )
        .map(|r| r.map(|native| Self { native, audio }))
    }
}

#[cfg(test)]
pub fn fixture() -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::Drop {
            settings: DropSettings::default(),
        },
        selected_output: DisplayTarget::All,
        render: Default::default(),
        overrides: Default::default(),
    }
}

#[cfg(test)]
pub fn mock_binary(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("paperdrop");
    let python = include_str!("controller/mock_renderer.py")
        .lines()
        .next()
        .unwrap();
    fs::write(&bin, format!("{python}\n{}", r#"
import os, pathlib, signal, sys, time
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
if '--export-still-png' in args:
    assert all(k not in os.environ for k in ('WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'DISPLAY', 'PAPERTOY_MANAGED'))
    assert '--audio' not in args and '--audio-source' not in args and '--status-fd' not in args
    output = pathlib.Path(args[args.index('--export-still-png') + 1])
    assert args[-7:] == ['--width', '384', '--height', '216', '--frames', '20', '--test-beat']
    (root/'still-path').write_text(str(output))
    if (root/'stall-preview').exists():
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        output.write_bytes(b'incomplete')
        (root/'preview-pid').write_text(str(os.getpid()))
        signal.pause()
    output.write_bytes((root/'preview.png').read_bytes())
    sys.exit(0)
assert 'PAPERTOY_MANAGED' not in os.environ
assert not (root/'pid').exists() or not pathlib.Path('/proc', (root/'pid').read_text()).exists()
fd = int(args[args.index('--status-fd') + 1]); assert fd >= 3
(root/'drop-args').write_text('\n'.join(args))
(root/'drop-pid').write_text(str(os.getpid()))
for filename, msg in [('drop-error', b'ERROR BadPreset\n'), ('drop-invalid', b'x'*257), ('drop-wait', b'WAITING_FOR_OUTPUT\n')]:
    if (root/filename).exists():
        os.write(fd,msg)
        signal.pause()
if (root/'drop-eof').exists():
    os.close(fd)
    signal.pause()
if (root/'drop-stall').exists(): signal.pause()
os.write(fd,b'RE'); time.sleep(.02); os.write(fd,b'ADY\n')
while not (root/'drop-lose-output').exists(): time.sleep(.01)
os.write(fd,b'WAITING_FOR_OUTPUT\n')
sys.exit(0)
"#)).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    bin
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drop_uses_literal_arguments_and_gates_microphone_at_launch() {
        let dir = tempfile::tempdir().unwrap();
        let preset = dir.path().join("deck A.milk");
        let second = dir.path().join("deck B.MILK");
        fs::write(&preset, "").unwrap();
        fs::write(&second, "").unwrap();
        let mut p = fixture();
        assert!(
            !args(&p, false)
                .unwrap()
                .iter()
                .any(|v| v.starts_with("--audio") || v.starts_with("--preset-dir"))
        );
        let Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.preset = DropPreset::File {
            path: preset.to_str().unwrap().into(),
        };
        settings.deck_b = Some(second.to_str().unwrap().into());
        settings.blend_mode = DropBlend::LumaKey;
        settings.audio = AudioMode::Microphone;
        p.selected_output = DisplayTarget::Named("DP-1".into());
        p.render.fps_cap = Some(17);
        assert!(args(&p, false).is_err());
        let live = args(&p, true).unwrap();
        assert_eq!(
            &live[..6],
            [
                "--preset",
                preset.to_str().unwrap(),
                "--deck-b",
                second.to_str().unwrap(),
                "--blend-mode",
                "luma-key"
            ]
        );
        assert!(live.ends_with(&[
            "--output".into(),
            "DP-1".into(),
            "--fps".into(),
            "17".into(),
            "--audio".into(),
            "--audio-source".into(),
            "mic".into()
        ]));
        fs::remove_file(&second).unwrap();
        assert!(
            args(&p, true).is_ok(),
            "argument construction must not stat presets"
        );
        let settings = super::settings(&p.engine).unwrap();
        let err = preflight(settings, &AtomicBool::new(false), |p| fs::metadata(p)).unwrap_err();
        assert!(err.to_string().contains(second.to_str().unwrap()));
    }

    #[test]
    fn drop_status_protocol_is_bounded_and_reaps_failures() {
        use crate::native::Status;
        let stop = AtomicBool::new(false);
        for (mode, reason) in [
            ("drop-error", "BadPreset"),
            ("drop-invalid", "Invalid"),
            ("drop-eof", "closed its status pipe"),
            ("drop-stall", "timed out"),
            ("drop-wait", ""),
            ("", ""),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            if !mode.is_empty() {
                fs::write(root.join(mode), "").unwrap();
            }
            let mut r = NativeRenderer::start(
                "MilkDrop",
                &mock_binary(root),
                vec![],
                DisplayTarget::All,
                &stop,
                || Ok(()),
                Duration::from_secs(1),
            );
            let pid = fs::read_to_string(root.join("drop-pid")).unwrap();
            if mode.is_empty() {
                let r = r.as_mut().unwrap().as_mut().unwrap();
                fs::write(root.join("drop-lose-output"), "").unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                loop {
                    if let Some(status) = r.event().unwrap() {
                        assert_eq!(status, Status::WaitingForOutput);
                        break;
                    }
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(10));
                }
            } else if mode == "drop-wait" {
                assert!(matches!(r, Ok(None)));
            } else {
                assert!(matches!(&r, Err(e) if e.to_string().contains(reason)));
            }
            drop(r);
            assert!(
                !Path::new("/proc").join(pid).exists(),
                "leaked child for {mode}"
            );
        }
    }
}
