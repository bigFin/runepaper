// SPDX-License-Identifier: GPL-3.0-only
//! Native adapter; previews use style arguments without capture flags.
use papertoy_profile_store::{
    AudioMode, ConfirmedProfile, DisplayTarget, Engine, PipesCamera, PipesFinish, PipesJoints,
    PipesTheme,
};
#[cfg(test)]
use std::process::Command;
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn theme_name(theme: PipesTheme) -> &'static str {
    match theme {
        PipesTheme::Classic => "classic",
        PipesTheme::Jade => "jade",
        PipesTheme::Everforest => "everforest",
        PipesTheme::Cyber => "cyber",
        PipesTheme::Copper => "copper",
        PipesTheme::Mono => "mono",
        PipesTheme::Nord => "nord",
        PipesTheme::Sunset => "sunset",
        PipesTheme::Tokyo => "tokyo",
        PipesTheme::Amber => "amber",
        PipesTheme::Vapor => "vapor",
        PipesTheme::Aurora => "aurora",
        PipesTheme::Catppuccin => "catppuccin",
        PipesTheme::Gruvbox => "gruvbox",
        PipesTheme::Dracula => "dracula",
        PipesTheme::Rosepine => "rosepine",
    }
}
fn joints_name(joints: PipesJoints) -> &'static str {
    match joints {
        PipesJoints::Classic => "classic",
        PipesJoints::Mixed => "mixed",
        PipesJoints::Teapot => "teapot",
        PipesJoints::Crystal => "crystal",
        PipesJoints::Gear => "gear",
    }
}
fn camera_name(camera: PipesCamera) -> &'static str {
    match camera {
        PipesCamera::Static => "static",
        PipesCamera::Orbit => "orbit",
        PipesCamera::Drift => "drift",
    }
}
fn finish_name(finish: PipesFinish) -> &'static str {
    match finish {
        PipesFinish::Glossy => "glossy",
        PipesFinish::Matte => "matte",
        PipesFinish::Metallic => "metallic",
    }
}

pub fn style(engine: &Engine) -> io::Result<Vec<String>> {
    let Engine::Pipes {
        theme,
        joints,
        seed,
        speed,
        pipe_count,
        camera,
        camera_speed,
        radius,
        finish,
        wireframe,
        glow,
        pulse,
        ..
    } = engine
    else {
        return Err(io::Error::other("Expected 3D Pipes"));
    };
    let mut args = vec![
        "--theme".into(),
        theme_name(*theme).into(),
        "--joints".into(),
        joints_name(*joints).into(),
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
    if *camera != PipesCamera::Static {
        args.extend(["--camera".into(), camera_name(*camera).into()]);
    }
    if !camera_speed.is_one() {
        args.extend(["--camera-speed".into(), camera_speed.to_string()]);
    }
    if !radius.is_one() {
        args.extend(["--pipe-radius".into(), radius.to_string()]);
    }
    if *finish != PipesFinish::Glossy {
        args.extend(["--finish".into(), finish_name(*finish).into()]);
    }
    if *wireframe {
        args.push("--wireframe".into());
    }
    if *glow {
        args.push("--glow".into());
    }
    if !(0.0..=2.0).contains(&f64::from(*pulse)) {
        return Err(io::Error::other("Pipe pulse must be from 0 to 2."));
    }
    if !pulse.is_zero() {
        args.extend(["--pulse".into(), pulse.to_string()]);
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
    if profile.engine.audio_mode() != AudioMode::Off {
        let source = if profile.engine.audio_mode() == AudioMode::Microphone {
            "mic"
        } else {
            "desktop"
        };
        args.extend(["--audio".into(), "--audio-source".into(), source.into()]);
    }
    if let Some(app) = profile.engine.audio_app() {
        args.extend(["--audio-app".into(), app.to_owned()]);
    }
    if let Engine::Pipes { beat_clock, .. } = &profile.engine
        && let Some(port) = beat_clock.active_port()
    {
        args.extend(["--beat-clock".into(), port.to_string()]);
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
pub struct PipesRenderer(NativeRenderer, pub AudioMode, u64);
impl PipesRenderer {
    pub fn start(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
        microphone_confirmed: bool,
    ) -> io::Result<Option<Self>> {
        if profile.engine.audio_mode().uses_microphone() && !microphone_confirmed {
            return Err(io::Error::other("Microphone needs a new confirmation"));
        }
        Self::start_with_timeout(bin, profile, stop, guard, Duration::from_secs(8))
    }

    fn start_with_timeout(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
        timeout: Duration,
    ) -> io::Result<Option<Self>> {
        NativeRenderer::start_compatible(
            "3D Pipes",
            bin,
            args(profile)?,
            profile.selected_output.clone(),
            stop,
            guard,
            timeout,
            &[2],
            crate::native::DEFAULT_TERM_GRACE,
        )
        .map(|renderer| renderer.map(|r| Self(r, profile.engine.audio_mode(), 0)))
    }

    pub fn can_update(&self, old: &ConfirmedProfile, new: &ConfirmedProfile) -> bool {
        self.0.has_control()
            && old.selected_output == new.selected_output
            && old.render.fps_cap == new.render.fps_cap
            && old.engine.audio_app() == new.engine.audio_app()
            && matches!(
                (&old.engine, &new.engine),
                (
                    Engine::Pipes {
                        seed: a,
                        audio: x,
                        beat_clock: ca,
                        ..
                    },
                    Engine::Pipes {
                        seed: b,
                        audio: y,
                        beat_clock: cb,
                        ..
                    },
                ) if a == b && x == y && ca == cb
            )
    }

    pub fn update(
        &mut self,
        old: &ConfirmedProfile,
        new: &ConfirmedProfile,
        guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.can_update(old, new) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if old.engine == new.engine {
            return Ok(());
        }
        let Engine::Pipes {
            theme,
            joints,
            camera,
            camera_speed,
            radius,
            finish,
            wireframe,
            glow,
            pulse,
            speed,
            pipe_count,
            ..
        } = &new.engine
        else {
            unreachable!()
        };
        self.2 = self.2.wrapping_add(1);
        let seq = self.2;
        let speed = speed.map_or_else(|| "1".into(), |v| v.to_string());
        let pipes = pipe_count.unwrap_or(1);
        let Engine::Pipes {
            wireframe: old_wireframe,
            camera_speed: old_camera_speed,
            radius: old_radius,
            glow: old_glow,
            pulse: old_pulse,
            ..
        } = &old.engine
        else {
            unreachable!()
        };
        let mut cmd = format!(
            "STYLE {seq} theme={} joints={} camera={} finish={} speed={speed} pipes={pipes}",
            theme_name(*theme),
            joints_name(*joints),
            camera_name(*camera),
            finish_name(*finish)
        );
        // Older live-control engines reject unrecognized keys. Only send
        // new keys when changed, including a reset to the engine default.
        if old_wireframe != wireframe {
            cmd.push_str(if *wireframe {
                " wireframe=on"
            } else {
                " wireframe=off"
            });
        }
        if old_camera_speed != camera_speed {
            cmd.push_str(&format!(" camera-speed={camera_speed}"));
        }
        if old_radius != radius {
            cmd.push_str(&format!(" radius={radius}"));
        }
        if old_glow != glow {
            cmd.push_str(if *glow { " glow=on" } else { " glow=off" });
        }
        if old_pulse != pulse {
            cmd.push_str(&format!(" pulse={pulse}"));
        }
        cmd.push('\n');
        self.0
            .control(&cmd, seq, Instant::now() + Duration::from_secs(2), guard)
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
            camera: Default::default(),
            finish: Default::default(),
            wireframe: false,
            glow: false,
            pulse: Default::default(),
            camera_speed: papertoy_profile_store::DropNumber::one(),
            radius: papertoy_profile_store::DropNumber::one(),
            audio: Default::default(),
            audio_app: None,
            beat_clock: Default::default(),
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
        camera: Default::default(),
        finish: Default::default(),
        wireframe: false,
        glow: false,
        pulse: Default::default(),
        camera_speed: papertoy_profile_store::DropNumber::one(),
        radius: papertoy_profile_store::DropNumber::one(),
        audio: Default::default(),
        audio_app: None,
        beat_clock: Default::default(),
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
import os, sys, time, signal, pathlib, select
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
live='--live-control' in sys.argv
if live and (root/'older-pipes').exists():
    os.close(fd)
    (root/'older-pipes-rejected').write_text(str(os.getpid()))
    time.sleep(.04)
    sys.exit(2)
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
    while not (root/'lose-output').exists():
        if not live:
            time.sleep(.01)
            continue
        if not select.select([sys.stdin], [], [], .01)[0]: continue
        command = sys.stdin.readline()
        if not command: sys.exit(0)
        verb, seq, _ = command.split(' ', 2)
        assert verb == 'STYLE'
        with (root/'pipes-control').open('a') as log:
            log.write(f'{{os.getpid()}} {{command}}')
        if seq != '1' and (root/'pipes-stall-rollback').exists(): continue
        os.write(fd, f'OK {{seq}}\n'.encode())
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
    fn playback_app_is_a_literal_and_replaces_the_capture_stream() {
        let dir = tempfile::tempdir().unwrap();
        let bin = mock_binary(dir.path());
        let mut p = fixture();
        let Engine::Pipes {
            audio, audio_app, ..
        } = &mut p.engine
        else {
            unreachable!()
        };
        *audio = AudioMode::SystemPlayback;
        *audio_app = Some("Music App".into());
        assert!(args(&p).unwrap().windows(5).any(|flags| flags
            == [
                "--audio",
                "--audio-source",
                "desktop",
                "--audio-app",
                "Music App"
            ]));
        let live = PipesRenderer::start(&bin, &p, &AtomicBool::new(false), || Ok(()), false)
            .unwrap()
            .unwrap();
        for name in [Some("New app".into()), None] {
            let mut next = p.clone();
            let Engine::Pipes { audio_app, .. } = &mut next.engine else {
                unreachable!()
            };
            *audio_app = name;
            assert!(!live.can_update(&p, &next));
        }
    }

    #[test]
    fn published_geometry_launches_and_live_resets_without_restarting() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = mock_binary(root);
        let old = fixture();
        let mut edited = old.clone();
        let Engine::Pipes {
            joints,
            camera,
            camera_speed,
            radius,
            glow,
            ..
        } = &mut edited.engine
        else {
            unreachable!()
        };
        *joints = PipesJoints::Crystal;
        *camera = PipesCamera::Orbit;
        *camera_speed = 1.5.try_into().unwrap();
        *radius = 1.25.try_into().unwrap();
        *glow = true;
        let style = style(&edited.engine).unwrap();
        assert_eq!(
            style,
            [
                "--theme",
                "jade",
                "--joints",
                "crystal",
                "--seed",
                "18446744073709551615",
                "--camera",
                "orbit",
                "--camera-speed",
                "1.5",
                "--pipe-radius",
                "1.25",
                "--glow"
            ]
        );
        assert!(args(&edited).unwrap().starts_with(&style));
        let mut r = PipesRenderer::start(&bin, &old, &AtomicBool::new(false), || Ok(()), false)
            .unwrap()
            .unwrap();
        let pid = fs::read_to_string(root.join("native")).unwrap();
        r.update(&old, &edited, || Ok(())).unwrap();
        r.update(&edited, &old, || Ok(())).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("pipes-control")).unwrap(),
            format!(
                "{pid} STYLE 1 theme=jade joints=crystal camera=orbit finish=glossy speed=1 pipes=1 camera-speed=1.5 radius=1.25 glow=on\n{pid} STYLE 2 theme=jade joints=mixed camera=static finish=glossy speed=1 pipes=1 camera-speed=1 radius=1 glow=off\n"
            )
        );
        assert_eq!(fs::read_to_string(root.join("native")).unwrap(), pid);
    }

    #[test]
    fn gear_theme_and_pulse_launch_and_reset_without_restarting() {
        let root = tempfile::tempdir().unwrap();
        let bin = mock_binary(root.path());
        let old = fixture();
        let mut p = old.clone();
        let Engine::Pipes {
            theme,
            joints,
            pulse,
            ..
        } = &mut p.engine
        else {
            unreachable!()
        };
        *theme = PipesTheme::Rosepine;
        *joints = PipesJoints::Gear;
        *pulse = 1.2.try_into().unwrap();
        let preview = style(&p.engine).unwrap();
        assert!(preview.starts_with(&[
            "--theme".into(),
            "rosepine".into(),
            "--joints".into(),
            "gear".into()
        ]));
        assert!(preview.ends_with(&["--pulse".into(), "1.2".into()]));
        assert!(args(&p).unwrap().starts_with(&preview));
        let mut renderer =
            PipesRenderer::start(&bin, &old, &AtomicBool::new(false), || Ok(()), false)
                .unwrap()
                .unwrap();
        let pid = renderer.0.pid();
        renderer.update(&old, &p, || Ok(())).unwrap();
        renderer.update(&p, &old, || Ok(())).unwrap();
        assert_eq!(
            fs::read_to_string(root.path().join("pipes-control")).unwrap(),
            format!(
                "{pid} STYLE 1 theme=rosepine joints=gear camera=static finish=glossy speed=1 pipes=1 pulse=1.2\n{pid} STYLE 2 theme=jade joints=mixed camera=static finish=glossy speed=1 pipes=1 pulse=0\n"
            )
        );
    }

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
                    let child = crate::native::OwnedChild::new(
                        cmd.spawn().unwrap(),
                        crate::native::DEFAULT_TERM_GRACE,
                    );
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
        let mut r =
            PipesRenderer::start(&bin, &fixture(), &AtomicBool::new(false), || Ok(()), false)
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
        let result = PipesRenderer::start(
            &bin,
            &fixture(),
            &AtomicBool::new(false),
            || {
                if fs::read_to_string(root.join("native")).is_ok_and(|s| !s.is_empty()) {
                    Err(io::Error::other("Quiet mode changed"))
                } else {
                    Ok(())
                }
            },
            false,
        );
        assert!(matches!(result, Err(e) if e.to_string() == "Quiet mode changed"));
        let pid = fs::read_to_string(root.join("native")).unwrap();
        assert!(!Path::new("/proc").join(pid).exists());
    }

    #[test]
    fn legacy_exit_two_after_status_eof_reaps_probe_and_starts_without_control() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = mock_binary(root);
        fs::write(root.join("older-pipes"), "").unwrap();
        let profile = fixture();
        let child = PipesRenderer::start(&bin, &profile, &AtomicBool::new(false), || Ok(()), false)
            .unwrap()
            .unwrap();
        let rejected = fs::read_to_string(root.join("older-pipes-rejected")).unwrap();
        assert!(!Path::new("/proc").join(rejected).exists());
        assert!(
            !fs::read_to_string(root.join("native-args"))
                .unwrap()
                .contains("--live-control")
        );
        assert!(!child.can_update(&profile, &profile));
    }
}
