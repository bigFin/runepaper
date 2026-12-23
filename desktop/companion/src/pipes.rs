// SPDX-License-Identifier: GPL-3.0-only
//! Launch-only native adapter. The child owns no settings or audio resources.
use papertoy_profile_store::{ConfirmedProfile, DisplayTarget, Engine, PipesJoints, PipesTheme};
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};
#[cfg(test)]
use std::{process::Command, time::Instant};

pub fn style(engine: &Engine) -> io::Result<Vec<String>> {
    let Engine::Pipes {
        theme,
        joints,
        seed,
        speed,
        pipe_count,
    } = engine
    else {
        return Err(io::Error::other("Expected 3D Pipes"));
    };
    let mut args = vec![
        "--theme".into(),
        match theme {
            PipesTheme::Classic => "classic",
            PipesTheme::Jade => "jade",
            PipesTheme::Everforest => "everforest",
            PipesTheme::Cyber => "cyber",
            PipesTheme::Copper => "copper",
            PipesTheme::Mono => "mono",
        }
        .into(),
        "--joints".into(),
        match joints {
            PipesJoints::Classic => "classic",
            PipesJoints::Mixed => "mixed",
        }
        .into(),
    ];
    if let Some(seed) = seed {
        args.extend(["--seed".into(), seed.to_string()]);
    }
    if let Some(speed) = speed {
        args.extend(["--speed".into(), speed.to_string()]);
    }
    if let Some(count) = pipe_count {
        args.extend(["--pipe-count".into(), count.to_string()]);
    }
    Ok(args)
}
pub fn args(profile: &ConfirmedProfile) -> io::Result<Vec<String>> {
    profile.validate().map_err(io::Error::other)?;
    let mut args = style(&profile.engine)?;
    if let DisplayTarget::Named(name) = &profile.selected_output {
        if !crate::wire::valid_output(name) {
            return Err(io::Error::other("Expected one literal output name"));
        }
        args.extend(["--output".into(), name.clone()]);
    }
    if let Some(fps) = profile.render.fps_cap {
        args.extend(["--frame-rate".into(), fps.to_string()]);
    }
    Ok(args)
}

pub const MISSING: &str = "3D Pipes needs the external paperpipes executable. Install it or configure --pipes-renderer, then reopen RunePaper.";

pub fn discover(
    cli: Option<PathBuf>,
    env: Option<PathBuf>,
    path: Option<&OsStr>,
) -> Option<PathBuf> {
    crate::native::discover("paperpipes", cli, env, path)
}

use crate::native::NativeRenderer;
pub use crate::native::{Status, protect_child};
pub struct PipesRenderer(NativeRenderer);
impl PipesRenderer {
    pub fn start(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Option<Self>> {
        Self::start_with_timeout(bin, profile, stop, guard, Duration::from_secs(8))
    }

    fn start_with_timeout(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
        timeout: Duration,
    ) -> io::Result<Option<Self>> {
        NativeRenderer::start(
            "3D Pipes",
            bin,
            args(profile)?,
            profile.selected_output.clone(),
            stop,
            guard,
            timeout,
        )
        .map(|renderer| renderer.map(Self))
    }

    pub fn output(&self) -> &DisplayTarget {
        &self.0.output
    }

    pub fn event(&mut self) -> io::Result<Option<Status>> {
        self.0.event()
    }
}

#[cfg(test)]
pub fn fixture() -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::Pipes {
            theme: PipesTheme::Jade,
            speed: None,
            pipe_count: None,
            joints: PipesJoints::Mixed,
            seed: Some(u64::MAX),
        },
        render: papertoy_profile_store::RenderPreferences {
            fps_cap: Some(25),
            ..Default::default()
        },
        selected_output: DisplayTarget::All,
        overrides: Default::default(),
    }
}
#[test]
fn literal_arguments_and_capabilities() {
    let mut p = fixture();
    assert_eq!(
        args(&p).unwrap(),
        [
            "--theme",
            "jade",
            "--joints",
            "mixed",
            "--seed",
            "18446744073709551615",
            "--frame-rate",
            "25"
        ]
    );
    p.selected_output = DisplayTarget::Named("DP-1".into());
    p.engine = Engine::Pipes {
        theme: PipesTheme::Classic,
        speed: None,
        pipe_count: None,
        joints: PipesJoints::Classic,
        seed: None,
    };
    p.render.fps_cap = None;
    assert_eq!(
        args(&p).unwrap(),
        [
            "--theme", "classic", "--joints", "classic", "--output", "DP-1"
        ]
    );
    p.render.resolution = Some([100, 100]);
    assert!(args(&p).is_err());
    p.render.resolution = None;
    p.render.render_scale_percent = Some(50);
    assert!(args(&p).is_err());
    p.overrides.insert("DP-1".into(), p.render);
    p.render = Default::default();
    assert!(args(&p).is_err());
}

#[cfg(test)]
pub fn mock_binary(root: &Path) -> std::path::PathBuf {
    use std::{fs, os::unix::fs::PermissionsExt};
    let bin = root.join("pipes");
    let shebang = include_str!("controller/mock_renderer.py")
        .lines()
        .next()
        .unwrap();
    fs::write(
        &bin,
        format!(
            r#"{shebang}
import os, sys, time, signal, pathlib
root=pathlib.Path(__file__).parent
if '--export-still-png' in sys.argv:
    if (root/'stall-preview').exists():
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        (root/'preview-pid').write_text(str(os.getpid()))
        signal.pause()
    (root/'preview-args').write_text(' '.join(sys.argv[1:]))
    sys.stdout.buffer.write((root/'preview.png').read_bytes())
    sys.exit(0)
fd=int(sys.argv[sys.argv.index('--status-fd')+1])
assert 'PAPERTOY_MANAGED' not in os.environ
assert not (root/'pid').exists() or not pathlib.Path('/proc', (root/'pid').read_text()).exists(), 'overlapping wallpaper children'
(root/'native-args').write_text(' '.join(sys.argv[1:]))
if (root/'ignore-term').exists(): signal.signal(signal.SIGTERM, signal.SIG_IGN)
(root/'native').write_text(str(os.getpid()))
if (root/'exit').exists(): sys.exit(2)
if (root/'stall').exists(): signal.pause()
if (root/'invalid').exists(): os.write(fd,b'unexpected-status\n')
elif (root/'wait').exists(): os.write(fd,b'WAITING_FOR_OUTPUT\n')
else:
    os.write(fd,b'REA')
    time.sleep(.15)
    os.write(fd,b'DY\n')
    while not (root/'lose-output').exists(): time.sleep(.01)
    os.write(fd,b'WAITING_FOR_OUTPUT\n')
    sys.exit(0)
signal.pause()
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    bin
}

#[cfg(test)]
pub fn stalled_preview_pid(root: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(pid) = std::fs::read_to_string(root.join("preview-pid"))
            .ok()
            .and_then(|s| s.parse().ok())
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "Pipes preview never reached the stall"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn parent_death_kills_a_sigterm_ignoring_preview() {
        use std::os::unix::process::ExitStatusExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("stall-preview"), "").unwrap();
        let bin = mock_binary(root);
        // Linux signals a child when the specific spawning thread dies, even
        // if other threads in the parent process are alive and can reap it.
        let child = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut cmd = Command::new(bin);
                    cmd.arg("--export-still-png");
                    protect_child(&mut cmd);
                    let child = crate::native::OwnedChild(cmd.spawn().unwrap());
                    assert_eq!(stalled_preview_pid(root), child.0.id());
                    child
                })
                .join()
                .unwrap()
        });
        let mut child = child;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert_eq!(status.signal(), Some(libc::SIGKILL));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "preview survived the death of its owner"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn discover_only_executables_with_explicit_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cli = root.join("cli");
        let env = root.join("env");
        let on_path = root.join("paperpipes");
        for file in [&cli, &env, &on_path] {
            fs::write(file, "").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let path = Some(root.as_os_str());
        assert_eq!(
            discover(Some(cli.clone()), Some(env.clone()), path),
            Some(cli)
        );
        assert_eq!(discover(None, Some(env.clone()), path), Some(env));
        assert_eq!(discover(None, None, path), Some(on_path.clone()));
        assert_eq!(discover(Some(root.into()), None, path), None);
        fs::set_permissions(on_path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(discover(None, None, path), None);
        assert_eq!(discover(None, None, None), None);
    }

    #[test]
    fn split_ready_and_later_waiting_even_if_child_exits() {
        let dir = tempfile::tempdir().unwrap();
        let bin = mock_binary(dir.path());
        let mut r = PipesRenderer::start(&bin, &fixture(), &AtomicBool::new(false), || Ok(()))
            .unwrap()
            .unwrap();
        let pid = r.0.pid();
        assert_eq!(r.event().unwrap(), None);
        fs::write(dir.path().join("lose-output"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(event) = r.event().unwrap() {
                assert_eq!(event, Status::WaitingForOutput);
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(r);
        assert!(!Path::new("/proc").join(pid.to_string()).exists());
    }

    #[test]
    fn startup_wait_invalid_exit_and_timeout_all_reap() {
        for mode in ["wait", "invalid", "exit", "stall"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let bin = mock_binary(root);
            fs::write(root.join(mode), "").unwrap();
            if mode == "stall" {
                fs::write(root.join("ignore-term"), "").unwrap();
            }
            let result = PipesRenderer::start_with_timeout(
                &bin,
                &fixture(),
                &AtomicBool::new(false),
                || Ok(()),
                Duration::from_millis(500),
            );
            match (mode, result) {
                ("wait", Ok(None)) => (),
                ("stall", Err(e)) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
                ("invalid", Err(e)) => assert!(e.to_string().contains("Invalid 3D Pipes status")),
                ("exit", Err(_)) => (),
                _ => panic!("unexpected {mode} outcome"),
            }
            let pid = fs::read_to_string(root.join("native")).unwrap();
            assert!(
                !Path::new("/proc").join(pid).exists(),
                "{mode} leaked child"
            );
        }
    }

    #[test]
    fn revoked_start_reaps_the_pending_child() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = mock_binary(root);
        fs::write(root.join("stall"), "").unwrap();
        let result = PipesRenderer::start(&bin, &fixture(), &AtomicBool::new(false), || {
            if fs::read_to_string(root.join("native")).is_ok_and(|s| !s.is_empty()) {
                Err(io::Error::other("Quiet mode changed"))
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(e) if e.to_string() == "Quiet mode changed"));
        let pid = fs::read_to_string(root.join("native")).unwrap();
        assert!(!Path::new("/proc").join(pid).exists());
    }
}
