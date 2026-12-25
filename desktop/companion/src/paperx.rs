// SPDX-License-Identifier: GPL-3.0-only
//! Optional XScreenSaver adapter. Neither wallpaper nor preview takes audio input.
use crate::native::NativeRenderer;
use papertoy_profile_store::{
    ConfirmedProfile, DisplayTarget, Engine, PaperXSettings, valid_paperx_hack,
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub const TITLE: &str = "XScreenSaver";
// paperx serially stops both active and warming producers before reaping
// adopted helpers. Unlike the other engines it needs a full supervisor grace.
pub(crate) const TERM_GRACE: Duration = Duration::from_secs(3);
pub const MISSING: &str = "XScreenSaver is unavailable. Install paperx on PATH or set RUNEPAPER_PAPERX to its executable, then restart RunePaper.";
pub const PREVIEW_HEADER: &[u8] = b"paperx-live/1 384 216 rgba8\n";

pub fn discover() -> Option<PathBuf> {
    crate::native::discover(
        "paperx",
        None,
        std::env::var_os("RUNEPAPER_PAPERX").map(PathBuf::from),
        std::env::var_os("PATH").as_deref(),
    )
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hack {
    pub id: String,
    pub label: String,
    pub description: String,
}

fn parse_catalog(bytes: &[u8]) -> Vec<Hack> {
    let mut hacks = BTreeMap::new();
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let mut fields = line.splitn(3, '\t').map(str::trim);
        let (Some(id), Some(label), Some(description)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !valid_paperx_hack(id)
            || label.is_empty()
            || label.len() > 4096
            || description.len() > 4096
            || label
                .chars()
                .chain(description.chars())
                .any(char::is_control)
        {
            continue;
        }
        hacks.entry(id).or_insert_with(|| Hack {
            id: id.into(),
            label: label.into(),
            description: description.into(),
        });
    }
    hacks.into_values().collect()
}

pub fn catalog(bin: &Path, stop: &AtomicBool) -> Result<Vec<Hack>, String> {
    let mut command = Command::new(bin);
    crate::native::headless(&mut command);
    command.arg("--list-hacks");
    let reply = crate::validator::bounded(
        command,
        &[],
        Instant::now() + Duration::from_secs(3),
        512 * 1024,
        Some(stop),
    )
    .map_err(|e| format!("Could not read the paperx hack catalog: {e}"))?;
    if !reply.status.success() {
        return Err(format!("paperx could not list hacks: {}", reply.status));
    }
    let hacks = parse_catalog(&reply.stdout);
    if hacks.is_empty() {
        return Err("paperx returned no usable hacks.".into());
    }
    Ok(hacks)
}

pub fn settings(engine: &Engine) -> io::Result<&PaperXSettings> {
    match engine {
        Engine::PaperX { settings } => Ok(settings),
        _ => Err(io::Error::other("Expected XScreenSaver settings")),
    }
}

pub fn style(engine: &Engine) -> io::Result<[String; 2]> {
    let s = settings(engine)?;
    s.validate().map_err(io::Error::other)?;
    export_style(&s.hack)
}

/// Offline exports use the selected hack, not wallpaper display or tuning.
pub(crate) fn export_style(hack: &str) -> io::Result<[String; 2]> {
    if !valid_paperx_hack(hack) {
        return Err(io::Error::other("Invalid XScreenSaver hack ID"));
    }
    Ok(["--hack".into(), hack.into()])
}

fn tuning(engine: &Engine) -> io::Result<Vec<String>> {
    let mut args = style(engine)?.to_vec();
    let s = settings(engine)?;
    args.extend([
        "--fps".into(),
        s.fps.to_string(),
        "--render-scale".into(),
        f32::from(s.render_scale).to_string(),
    ]);
    Ok(args)
}

pub fn screensaver_args(engine: &Engine) -> io::Result<Vec<String>> {
    let mut args = vec!["--screensaver".into(), "--dismiss-on-input".into()];
    args.extend(tuning(engine)?);
    Ok(args)
}

pub fn args(profile: &ConfirmedProfile) -> io::Result<Vec<String>> {
    profile.validate().map_err(io::Error::other)?;
    let mut args = tuning(&profile.engine)?;
    if let DisplayTarget::Named(name) = &profile.selected_output {
        args.extend(["--output".into(), name.clone()]);
    }
    Ok(args)
}

// A correlated ERR confirms no warm buffer was promoted. Do not flash the
// old wallpaper trying to restart a hack paperx already refused.
// UnknownCommand is excluded so older paperx binaries fall back to restart.
pub fn kept_previous(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<crate::native::ControlRejected>())
        && !crate::native::is_unknown_command(error)
}

pub struct PaperXRenderer {
    pub native: NativeRenderer,
    sequence: u64,
}
impl PaperXRenderer {
    pub fn start(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Option<Self>> {
        NativeRenderer::start_compatible(
            TITLE,
            bin,
            args(profile)?,
            profile.selected_output.clone(),
            stop,
            guard,
            Duration::from_secs(8),
            &[1, 2],
            TERM_GRACE,
        )
        .map(|r| {
            r.map(|native| Self {
                native,
                sequence: 0,
            })
        })
    }
    pub fn can_update(&self, old: &ConfirmedProfile, new: &ConfirmedProfile) -> bool {
        self.native.has_control()
            && old.selected_output == new.selected_output
            && new.validate().is_ok()
            && matches!(
                (settings(&old.engine), settings(&new.engine)),
                (Ok(a), Ok(b))
                    if (a.fps == b.fps && a.render_scale == b.render_scale)
                        || a.hack == b.hack
            )
    }
    pub fn update(
        &mut self,
        old: &ConfirmedProfile,
        new: &ConfirmedProfile,
        mut guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.can_update(old, new) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let (a, b) = (settings(&old.engine)?, settings(&new.engine)?);
        guard()?;
        if a.hack != b.hack {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            self.native.control(
                &format!("HACK {seq} {}\n", b.hack),
                seq,
                // The engine can spend up to seven seconds warming a hack.
                Instant::now() + Duration::from_secs(8),
                guard,
            )?;
            return Ok(());
        }
        let mut mutated = false;
        let mut send =
            |command: String, seq: u64, timeout: Duration, mutated: bool| -> io::Result<()> {
                match self
                    .native
                    .control(&command, seq, Instant::now() + timeout, &mut guard)
                {
                    Ok(()) => Ok(()),
                    Err(error) if crate::native::is_unknown_command(&error) => {
                        Err(io::Error::new(io::ErrorKind::Unsupported, error))
                    }
                    Err(error) if mutated => Err(io::Error::other(error.to_string())),
                    Err(error) => Err(error),
                }
            };
        if a.fps != b.fps {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            send(
                format!("FPS {seq} {}\n", b.fps),
                seq,
                Duration::from_secs(2),
                false,
            )?;
            mutated = true;
        }
        if a.render_scale != b.render_scale {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            send(
                format!("SCALE {seq} {}\n", f32::from(b.render_scale)),
                seq,
                // SCALE warms a resized Xvfb/hack pair, just like HACK.
                Duration::from_secs(8),
                mutated,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn fixture(hack: &str) -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::PaperX {
            settings: PaperXSettings {
                hack: hack.into(),
                ..Default::default()
            },
        },
        selected_output: DisplayTarget::All,
        render: Default::default(),
        overrides: Default::default(),
    }
}

#[cfg(test)]
pub(crate) fn mock_binary(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let shebang = include_str!("controller/mock_renderer.py")
        .lines()
        .next()
        .unwrap();
    let path = root.join("paperx");
    std::fs::write(
        &path,
        format!(
            "{shebang}\n{}",
            r#"
import os, pathlib, signal, sys, time
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
fd = int(args[args.index('--status-fd') + 1]); assert fd >= 3
assert not any(a.startswith('--audio') for a in args)
live = '--live-control' in args
if live and (root/'legacy').exists():
    (root/'legacy-pid').write_text(str(os.getpid()))
    os.close(fd)
    time.sleep(.04)
    sys.exit(1)
if (root/'reject-resized-start').exists() and args[args.index('--render-scale') + 1] == '0.5':
    (root/'rejected-resized-pid').write_text(str(os.getpid()))
    sys.exit(3)
(root/'paperx-args').write_text('\n'.join(args))
(root/'paperx-pid').write_text(str(os.getpid()))
os.write(fd, b'RE'); os.write(fd, b'ADY\n')
if not live: signal.pause()
for command in sys.stdin:
    verb, seq, value = command.split()
    assert verb in ('HACK', 'FPS', 'SCALE')
    with (root/'paperx-control').open('a') as log: log.write(command)
    if seq != '1' and (root/'stall-rollback').exists(): continue
    if verb in ('FPS', 'SCALE') and (root/'legacy-tuning').exists():
        os.write(fd, f'ERR {seq} UnknownCommand\n'.encode())
    elif verb == 'SCALE' and (root/'reject-scale').exists():
        os.write(fd, f'ERR {seq} WarmupTimeout\n'.encode())
    elif verb == 'HACK' and value == 'bad':
        os.write(fd, f'ERR {seq} UnknownHack\n'.encode())
    elif verb == 'HACK' and value == 'wrong-sequence':
        os.write(fd, b'OK 777\n')
    elif verb == 'HACK' and value == 'invalid-reply':
        os.write(fd, b'ERR 4 \n')
    else:
        os.write(fd, f'OK {seq}\n'.encode())
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_validates_trims_sorts_and_deduplicates() {
        let hacks = parse_catalog(b" zoom\tZoom \tA description \r\n\tEmpty\tBad\n../hack\tBad\tBad\n-flag\tBad\tBad\nwrong id\tBad\tBad\nmalformed\nalpha\tAlpha\tFirst\nalpha\tDuplicate\tSecond\nno-label\t \tbad\nutf\tBad\xff\tInvalid\ncontrols\tBad\tbad\x01\n");
        assert_eq!(
            hacks.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            ["alpha", "zoom"]
        );
        assert_eq!(
            (&*hacks[0].label, &*hacks[0].description),
            ("Alpha", "First")
        );
        assert_eq!(
            (&*hacks[1].label, &*hacks[1].description),
            ("Zoom", "A description")
        );
    }

    #[test]
    fn wallpaper_and_screensaver_generate_only_literal_silent_flags() {
        let mut p = fixture("glmatrix");
        assert_eq!(
            args(&p).unwrap(),
            [
                "--hack",
                "glmatrix",
                "--fps",
                "30",
                "--render-scale",
                "0.75"
            ]
        );
        p.selected_output = DisplayTarget::Named("DP-2".into());
        assert!(
            args(&p)
                .unwrap()
                .ends_with(&["--output".into(), "DP-2".into()])
        );
        assert_eq!(
            screensaver_args(&p.engine).unwrap(),
            [
                "--screensaver",
                "--dismiss-on-input",
                "--hack",
                "glmatrix",
                "--fps",
                "30",
                "--render-scale",
                "0.75"
            ]
        );
        p.selected_output = DisplayTarget::Named("DP-1,DP-2".into());
        assert!(args(&p).is_err());
        assert!(args(&fixture("x\nHACK 2 bsod")).is_err());
    }

    #[test]
    fn hack_control_matches_sequence_and_validates_ack_and_error_lines() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture("glmatrix");
        let mut r = PaperXRenderer::start(
            &mock_binary(root.path()),
            &p,
            &AtomicBool::new(false),
            || Ok(()),
        )
        .unwrap()
        .unwrap();
        assert!(r.can_update(&p, &fixture("bsod")));
        let mut different_rate = fixture("bsod");
        let Engine::PaperX { settings } = &mut different_rate.engine else {
            unreachable!()
        };
        settings.fps = 10;
        // Changing both hack and FPS still restarts instead of chaining HACK + FPS.
        assert!(!r.can_update(&p, &different_rate));
        // Changing only FPS or render_scale on the same hack uses live control.
        let mut same_hack_fps = fixture("glmatrix");
        let Engine::PaperX { settings } = &mut same_hack_fps.engine else {
            unreachable!()
        };
        settings.fps = 15;
        assert!(r.can_update(&p, &same_hack_fps));
        r.update(&p, &fixture("bsod"), || Ok(())).unwrap();
        for (hack, reason) in [
            ("bad", "UnknownHack"),
            ("wrong-sequence", "Unexpected"),
            ("invalid-reply", "Invalid renderer control rejection"),
        ] {
            let error = r.update(&p, &fixture(hack), || Ok(())).unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
        }
        r.update(&p, &same_hack_fps, || Ok(())).unwrap();
        let mut same_hack_scale = same_hack_fps.clone();
        let Engine::PaperX { settings } = &mut same_hack_scale.engine else {
            unreachable!()
        };
        settings.render_scale = 0.5.into();
        assert!(r.can_update(&same_hack_fps, &same_hack_scale));
        r.update(&same_hack_fps, &same_hack_scale, || Ok(()))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("paperx-control")).unwrap(),
            "HACK 1 bsod\nHACK 2 bad\nHACK 3 wrong-sequence\nHACK 4 invalid-reply\nFPS 5 15\nSCALE 6 0.5\n"
        );
        // Legacy paperx replying ERR <seq> UnknownCommand triggers restart fallback (not kept_previous).
        std::fs::write(root.path().join("legacy-tuning"), "").unwrap();
        let legacy_err = r.update(&same_hack_scale, &p, || Ok(())).unwrap_err();
        assert_eq!(legacy_err.kind(), io::ErrorKind::Unsupported);
        assert!(!kept_previous(&legacy_err));
        let pid = r.native.pid();
        drop(r);
        assert!(!Path::new("/proc").join(pid.to_string()).exists());
    }

    #[test]
    fn old_paperx_restarts_at_most_once_without_control_flag() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("legacy"), "").unwrap();
        let p = fixture("glmatrix");
        let r = PaperXRenderer::start(
            &mock_binary(root.path()),
            &p,
            &AtomicBool::new(false),
            || Ok(()),
        )
        .unwrap()
        .unwrap();
        let rejected = std::fs::read_to_string(root.path().join("legacy-pid")).unwrap();
        assert!(!Path::new("/proc").join(rejected).exists());
        assert!(!r.can_update(&p, &fixture("bsod")));
    }
}
