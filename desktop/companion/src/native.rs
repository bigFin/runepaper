// SPDX-License-Identifier: GPL-3.0-only
//! Status pipe and process ownership shared by the external wallpaper engines.
use papertoy_profile_store::DisplayTarget;
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(crate) struct OwnedChild(pub(crate) Child);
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
pub fn discover(
    executable_name: &str,
    cli: Option<PathBuf>,
    env: Option<PathBuf>,
    path: Option<&OsStr>,
) -> Option<PathBuf> {
    fn executable(path: PathBuf) -> Option<PathBuf> {
        let path = std::path::absolute(path).ok()?;
        if !path.is_file() {
            return None;
        }
        let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: cpath is a NUL-terminated path valid for the call.
        (unsafe { libc::faccessat(libc::AT_FDCWD, cpath.as_ptr(), libc::X_OK, libc::AT_EACCESS) }
            == 0)
            .then_some(path)
    }
    // An explicit setting is authoritative, even if it is stale. Do not
    // silently execute a different binary from PATH in that case.
    if let Some(explicit) = cli.or(env) {
        if explicit.as_os_str().is_empty() {
            return None;
        }
        return executable(explicit);
    }
    std::env::split_paths(path?).find_map(|dir| executable(dir.join(executable_name)))
}

pub fn protect_child(cmd: &mut Command) {
    let parent = std::process::id();
    cmd.env_remove("PAPERTOY_MANAGED");
    // SAFETY: Linux prctl and getppid use no allocations after fork.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent as i32 {
                return Err(io::Error::from_raw_os_error(libc::ECHILD));
            }
            Ok(())
        });
    }
}

/// Native tools are trusted executables, but offscreen commands must not
/// discover the running desktop or its audio graph via inherited settings.
pub fn headless(cmd: &mut Command) {
    cmd.env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("XDG_RUNTIME_DIR")
        .env("PIPEWIRE_RUNTIME_DIR", "/dev/null")
        .env("PULSE_SERVER", "unix:/dev/null");
    protect_child(cmd);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    WaitingForOutput,
}

enum StatusLine {
    Playback(Status),
    Ack(u64),
    Rejected(u64, String),
}

pub struct NativeRenderer {
    child: OwnedChild,
    status: io::PipeReader,
    line: Vec<u8>,
    label: &'static str,
    pub output: DisplayTarget,
}
impl NativeRenderer {
    pub fn start_compatible(
        label: &'static str,
        bin: &Path,
        args: Vec<String>,
        output: DisplayTarget,
        stop: &AtomicBool,
        mut guard: impl FnMut() -> io::Result<()>,
        timeout: Duration,
    ) -> io::Result<Option<Self>> {
        let mut live = args.clone();
        live.push("--live-control".into());
        match Self::start_mode(
            label,
            bin,
            live,
            output.clone(),
            stop,
            &mut guard,
            timeout,
            true,
        ) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                Self::start_mode(label, bin, args, output, stop, guard, timeout, false)
            }
            result => result,
        }
    }

    #[cfg(test)]
    pub fn start(
        label: &'static str,
        bin: &Path,
        args: Vec<String>,
        output: DisplayTarget,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
        timeout: Duration,
    ) -> io::Result<Option<Self>> {
        Self::start_mode(label, bin, args, output, stop, guard, timeout, false)
    }

    pub fn start_mode(
        label: &'static str,
        bin: &Path,
        args: Vec<String>,
        output: DisplayTarget,
        stop: &AtomicBool,
        mut guard: impl FnMut() -> io::Result<()>,
        timeout: Duration,
        live: bool,
    ) -> io::Result<Option<Self>> {
        let (status, writer) = io::pipe()?;
        crate::validator::nonblocking(&status)?;
        let fd = writer.as_raw_fd();
        let mut cmd = Command::new(bin);
        cmd.args(args).arg("--status-fd").arg(fd.to_string());
        // SAFETY: only the child clears CLOEXEC on our pinned write end.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut check = || {
            if stop.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Quitting"));
            }
            guard()
        };
        check()?;
        protect_child(&mut cmd);
        let child = OwnedChild(
            cmd.stdin(if live { Stdio::piped() } else { Stdio::null() })
                .spawn()?,
        );
        if let Some(stdin) = &child.0.stdin {
            crate::validator::nonblocking(stdin)?;
        }
        drop(writer);
        let mut r = Self {
            child,
            status,
            line: Vec::new(),
            label,
            output,
        };
        let deadline = Instant::now() + timeout;
        loop {
            check()?;
            let event = match r.event() {
                Err(e) if live && e.kind() == io::ErrorKind::UnexpectedEof => {
                    // Legacy engines reject the flag with exit 2. Closing
                    // the status fd does not mean the child is waitable yet.
                    let exit_deadline = deadline.min(Instant::now() + Duration::from_millis(250));
                    loop {
                        check()?;
                        if let Some(exit) = r.child.0.try_wait()? {
                            if exit.code() == Some(2) {
                                return Err(io::Error::new(io::ErrorKind::Unsupported, e));
                            }
                            break;
                        }
                        let remaining = exit_deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        std::thread::sleep(remaining.min(Duration::from_millis(10)));
                    }
                    return Err(e);
                }
                event => event?,
            };
            if let Some(status) = event {
                return Ok((status == Status::Ready).then_some(r));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{label} timed out before READY"),
                ));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    #[cfg(test)]
    pub fn pid(&self) -> u32 {
        self.child.0.id()
    }

    pub fn event(&mut self) -> io::Result<Option<Status>> {
        match self.read_status()? {
            Some(StatusLine::Playback(event)) => Ok(Some(event)),
            None => Ok(None),
            Some(_) => Err(io::Error::other("Unexpected renderer control reply")),
        }
    }

    pub fn has_control(&self) -> bool {
        self.child.0.stdin.is_some()
    }

    pub fn control(
        &mut self,
        command: &str,
        seq: u64,
        deadline: Instant,
        mut guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let label = self.label;
        let check = |guard: &mut dyn FnMut() -> io::Result<()>| {
            guard()?;
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{label} live control timed out"),
                ));
            }
            Ok(())
        };
        let stdin = self
            .child
            .0
            .stdin
            .as_mut()
            .ok_or(io::ErrorKind::Unsupported)?;
        let mut bytes = command.as_bytes();
        while !bytes.is_empty() {
            check(&mut guard)?;
            match stdin.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
        loop {
            check(&mut guard)?;
            match self.read_status()? {
                Some(StatusLine::Ack(reply)) if reply == seq => return Ok(()),
                Some(StatusLine::Rejected(reply, reason)) if reply == seq => {
                    return Err(io::Error::other(format!(
                        "{label} rejected live control: {reason}"
                    )));
                }
                Some(StatusLine::Playback(Status::Ready)) => (),
                Some(_) => {
                    return Err(io::Error::other(format!(
                        "Unexpected {label} control status"
                    )));
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    fn read_status(&mut self) -> io::Result<Option<StatusLine>> {
        let exited = self.child.0.try_wait()?;
        let closed = |kind| {
            io::Error::new(
                kind,
                exited.map_or_else(
                    || format!("{} closed its status pipe", self.label),
                    |exit| format!("{} exited: {exit}", self.label),
                ),
            )
        };
        let mut byte = [0];
        loop {
            match self.status.read(&mut byte) {
                Ok(0) => {
                    let kind = if self.line.is_empty() {
                        io::ErrorKind::UnexpectedEof
                    } else {
                        io::ErrorKind::InvalidData
                    };
                    return Err(closed(kind));
                }
                Ok(_) => self.line.push(byte[0]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return if exited.is_some() {
                        Err(closed(io::ErrorKind::Other))
                    } else {
                        Ok(None)
                    };
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            if self.line.len() > 256 || byte[0] == b'\n' {
                return match std::mem::take(&mut self.line).as_slice() {
                    b"READY\n" if exited.is_none() => Ok(Some(StatusLine::Playback(Status::Ready))),
                    b"READY\n" => Err(closed(io::ErrorKind::Other)),
                    b"WAITING_FOR_OUTPUT\n" => {
                        Ok(Some(StatusLine::Playback(Status::WaitingForOutput)))
                    }
                    line if line.starts_with(b"OK ")
                        && line.ends_with(b"\n")
                        && exited.is_none() =>
                    {
                        let seq = std::str::from_utf8(&line[3..line.len() - 1])
                            .ok()
                            .and_then(|s| s.parse().ok())
                            .ok_or_else(|| io::Error::other("Invalid renderer control sequence"))?;
                        Ok(Some(StatusLine::Ack(seq)))
                    }
                    line if line.starts_with(b"ERR ")
                        && line.ends_with(b"\n")
                        && exited.is_none() =>
                    {
                        let (seq, reason) = std::str::from_utf8(&line[4..line.len() - 1])
                            .ok()
                            .and_then(|text| text.split_once(' '))
                            .filter(|(_, reason)| {
                                !reason.is_empty() && !reason.chars().any(char::is_control)
                            })
                            .and_then(|(seq, reason)| Some((seq.parse().ok()?, reason.to_owned())))
                            .ok_or_else(|| {
                                io::Error::other("Invalid renderer control rejection")
                            })?;
                        Ok(Some(StatusLine::Rejected(seq, reason)))
                    }
                    line if line.starts_with(b"ERROR ") && line.ends_with(b"\n") => {
                        let reason =
                            std::str::from_utf8(&line[6..line.len() - 1])
                                .ok()
                                .filter(|reason| {
                                    !reason.is_empty() && !reason.chars().any(char::is_control)
                                });
                        Err(io::Error::other(reason.map_or_else(
                            || format!("Invalid {} status", self.label),
                            |reason| format!("{}: {reason}", self.label),
                        )))
                    }
                    _ => Err(io::Error::other(format!("Invalid {} status", self.label))),
                };
            }
        }
    }
}
