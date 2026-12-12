// SPDX-License-Identifier: GPL-3.0-only
//! Launch-only native adapter. The child owns no settings or audio resources.
use papertoy_profile_store::{ConfirmedProfile, DisplayTarget, Engine, PipesJoints, PipesTheme};
use std::{
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub fn style(engine: &Engine) -> io::Result<Vec<String>> {
    let Engine::Pipes {
        theme,
        joints,
        seed,
    } = engine
    else {
        return Err(io::Error::other("Expected 3D Pipes"));
    };
    let mut args = vec![
        "--theme".into(),
        match theme {
            PipesTheme::Classic => "classic",
            PipesTheme::Jade => "jade",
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

pub struct OwnedChild(pub Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let child = &mut self.0;
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        // An unreaped child retains its PID until wait.
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(750);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
pub fn spawn(mut cmd: Command) -> io::Result<OwnedChild> {
    let parent = std::process::id();
    cmd.stdin(Stdio::null()).env_remove("PAPERTOY_MANAGED");
    // SAFETY: Linux prctl and getppid use no allocations after fork.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1
                || libc::getppid() != parent as i32
            {
                return Err(io::Error::from_raw_os_error(libc::ECHILD));
            }
            Ok(())
        });
    }
    cmd.spawn().map(OwnedChild)
}
pub struct PipesRenderer {
    child: OwnedChild,
    status: io::PipeReader,
    line: Vec<u8>,
    pub output: DisplayTarget,
}
impl PipesRenderer {
    pub fn start(
        bin: &Path,
        profile: &ConfirmedProfile,
        mut guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Option<Self>> {
        let (status, writer) = io::pipe()?;
        crate::validator::nonblocking(&status)?;
        let fd = writer.as_raw_fd();
        let mut cmd = Command::new(bin);
        cmd.args(args(profile)?)
            .arg("--status-fd")
            .arg(fd.to_string());
        // SAFETY: only the child clears CLOEXEC on our pinned write end.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        guard()?;
        let child = spawn(cmd)?;
        drop(writer);
        let mut r = Self {
            child,
            status,
            line: Vec::new(),
            output: profile.selected_output.clone(),
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            guard()?;
            if let Some(ready) = r.event()? {
                return Ok(ready.then_some(r));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "3D Pipes timed out before READY",
                ));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    pub fn event(&mut self) -> io::Result<Option<bool>> {
        if let Some(exit) = self.child.0.try_wait()? {
            return Err(io::Error::other(format!("3D Pipes exited: {exit}")));
        }
        let mut byte = [0];
        loop {
            match self.status.read(&mut byte) {
                Ok(0) => return Err(io::Error::other("3D Pipes closed its status pipe")),
                Ok(_) => self.line.push(byte[0]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            }
            if self.line.len() > b"WAITING_FOR_OUTPUT\n".len() || byte[0] == b'\n' {
                return match std::mem::take(&mut self.line).as_slice() {
                    b"READY\n" => Ok(Some(true)),
                    b"WAITING_FOR_OUTPUT\n" => Ok(Some(false)),
                    _ => Err(io::Error::other("Invalid 3D Pipes status")),
                };
            }
        }
    }
}

#[cfg(test)]
pub fn fixture() -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::Pipes {
            theme: PipesTheme::Jade,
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
fd=int(sys.argv[sys.argv.index('--status-fd')+1])
(root/'native-args').write_text(' '.join(sys.argv[1:]))
(root/'native').write_text(str(os.getpid()))
if (root/'exit').exists():sys.exit(2)
if (root/'wait').exists(): os.write(fd,b'WAITING_FOR_OUTPUT\n')
else:
    os.write(fd,b'REA')
    time.sleep(.15)
    os.write(fd,b'DY\n')
signal.pause()
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    bin
}
