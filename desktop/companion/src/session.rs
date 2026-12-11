//! A private, per-display raise-only endpoint. The lifetime lock is never stolen.
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
    net::{UnixListener, UnixStream},
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

#[cfg(test)]
mod tests;

const LIMIT: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(3);

pub struct Primary {
    pub listener: UnixListener,
    path: PathBuf,
    _runtime_fd: File,
    _lock: File,
}
impl Primary {
    /// Stop accepting new activations while still holding the lifetime lock.
    pub fn remove_endpoint(&self) {
        let _ = fs::remove_file(&self.path);
    }
}
impl Drop for Primary {
    fn drop(&mut self) {
        self.remove_endpoint();
    }
}

fn runtime_stem(runtime: &Path, display: &OsStr) -> io::Result<(File, PathBuf, String)> {
    if !runtime.is_absolute() || display.is_empty() {
        return Err(io::Error::other(
            "need an absolute XDG_RUNTIME_DIR and nonempty WAYLAND_DISPLAY",
        ));
    }
    let fd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(runtime)?;
    let meta = fd.metadata()?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "XDG_RUNTIME_DIR must be a private, user-owned directory",
        ));
    }
    // A long fixture runtime path must not exceed sockaddr_un.sun_path. The fd pins the directory.
    let dir = PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
    // WAYLAND_DISPLAY may be either a socket basename or an absolute path. Both spellings
    // must refer to the same controller when they reach the same compositor.
    let socket = runtime.join(display);
    let identity = fs::canonicalize(&socket).unwrap_or(socket);
    let id = blake3::hash(identity.as_os_str().as_bytes()).to_hex();
    let stem = format!("papertoy-{}", &id[..24]);
    Ok((fd, dir, stem))
}

fn acquire_ofd_write_lock(file: &File) -> io::Result<()> {
    // SAFETY: zeroed libc::flock is valid; F_OFD_SETLK requires l_pid == 0.
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK as _;
    fl.l_whence = libc::SEEK_SET as _;
    fl.l_start = 0;
    fl.l_len = 0;
    fl.l_pid = 0;
    // SAFETY: file is an owned, writable descriptor and fl points to initialized memory.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &fl) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Lock-free check for whether a RunePaper controller currently owns this Wayland display.
/// Never creates files, acquires a lock, or connects to the activation socket.
pub fn is_active(runtime: &Path, display: &OsStr) -> io::Result<bool> {
    let (_fd, dir, stem) = runtime_stem(runtime, display)?;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(dir.join(format!("{stem}.lock")))
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("session lock must be a regular file"));
    }
    // SAFETY: zeroed libc::flock is valid; F_OFD_GETLK requires l_pid == 0.
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_RDLCK as _;
    fl.l_whence = libc::SEEK_SET as _;
    fl.l_start = 0;
    fl.l_len = 0;
    fl.l_pid = 0;
    // SAFETY: file is an owned readable descriptor and fl is mutable initialized memory.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_GETLK, &mut fl) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(fl.l_type != libc::F_UNLCK as libc::c_short)
}

pub fn claim(runtime: &Path, display: &OsStr, activate: bool) -> io::Result<Option<Primary>> {
    let (fd, dir, stem) = runtime_stem(runtime, display)?;
    let path = dir.join(format!("{stem}.sock"));
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(dir.join(format!("{stem}.lock")))?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other("session lock must be a regular file"));
    }
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => {
                acquire_ofd_write_lock(&lock)?;
                if let Err(e) = fs::remove_file(&path)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(e);
                }
                let listener = UnixListener::bind(&path)?;
                return Ok(Some(Primary {
                    listener,
                    path,
                    _runtime_fd: fd,
                    _lock: lock,
                }));
            }
            // A login event must not wake, resume or focus an existing controller.
            Err(std::fs::TryLockError::WouldBlock) if !activate => return Ok(None),
            Err(std::fs::TryLockError::WouldBlock) => (),
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
        match UnixStream::connect(&path) {
            Ok(mut s) => {
                s.set_read_timeout(Some(TIMEOUT))?;
                s.set_write_timeout(Some(TIMEOUT))?;
                let token = env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
                if token.len() > LIMIT {
                    return Err(io::Error::other("activation token too long"));
                }
                s.write_all(token.as_bytes())?;
                s.shutdown(Shutdown::Write)?;
                let mut ack = [0];
                s.read_exact(&mut ack)?;
                if ack != [1] {
                    return Err(io::Error::other("primary refused activation"));
                }
                return Ok(None);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && start.elapsed() < TIMEOUT =>
            {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e),
        }
    }
}

/// Only an optional token is accepted, never a command, path or renderer configuration.
pub fn serve(listener: UnixListener, raise: impl Fn(Option<String>)) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let mut buf = Vec::new();
        if stream.set_read_timeout(Some(TIMEOUT)).is_err()
            || (&mut stream)
                .take(LIMIT as u64 + 1)
                .read_to_end(&mut buf)
                .is_err()
            || buf.len() > LIMIT
        {
            continue;
        }
        let Ok(token) = String::from_utf8(buf) else {
            continue;
        };
        raise((!token.is_empty()).then_some(token));
        let _ = stream.write_all(&[1]);
    }
}
