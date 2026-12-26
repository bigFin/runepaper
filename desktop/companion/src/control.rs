// SPDX-License-Identifier: GPL-3.0-only
//! One bounded JSON request per connection, from the session owner only.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_REQUEST: usize = 4096;
const MAX_RESPONSE: usize = 1024 * 1024;
const READ: Duration = Duration::from_millis(750);
const ACTION: Duration = Duration::from_secs(25);
pub const MIC: &str = "MicrophoneConsentRequired";
pub const MIC_MESSAGE: &str = "Open Settings to explicitly confirm microphone capture.";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub monitor: Option<String>,
    pub command: Command,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "args",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum Command {
    Status,
    Next,
    Prev,
    Scene {
        name: String,
    },
    Pause,
    Resume,
    TogglePause,
    ColorRoll {
        seed: Option<u64>,
    },
    ColorUndo,
    Remash {
        seed: Option<u64>,
    },
    Undo,
    // Constructed only by the local performance bridge. Not a JSON IPC verb.
    #[serde(skip)]
    Knobs(crate::performance::Knobs),
}

pub type Reply = mpsc::SyncSender<Value>;

pub fn error(code: &str, message: impl std::fmt::Display) -> Value {
    json!({"ok": false, "error": {"code": code, "message": message.to_string()}})
}

pub fn mic() -> Value {
    error(MIC, MIC_MESSAGE)
}

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = std::mem::size_of_val(&cred) as libc::socklen_t;
    // SAFETY: both output buffers are valid for the supplied lengths.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut size,
        )
    };
    if rc != 0 {
        Err(io::Error::last_os_error())
    } else if size as usize != std::mem::size_of_val(&cred) {
        Err(io::Error::other("Invalid peer credentials"))
    } else {
        Ok(cred.uid)
    }
}

fn line(stream: &UnixStream, max: usize, timeout: Duration) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut reader = BufReader::new(stream);
    let mut bytes = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(remaining))?;
        let input = reader.fill_buf()?;
        let newline = input.iter().position(|&b| b == b'\n');
        let n = newline.unwrap_or(input.len());
        if input.is_empty() || n > max - bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected one bounded newline-terminated JSON message",
            ));
        }
        bytes.extend_from_slice(&input[..n]);
        if newline.is_some() {
            return Ok(bytes);
        }
        reader.consume(n);
    }
}

fn write(stream: &mut UnixStream, value: &impl Serialize) -> io::Result<()> {
    stream.set_write_timeout(Some(READ))?;
    let mut bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX_RESPONSE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Control message is too long",
        ));
    }
    bytes.push(b'\n');
    stream.write_all(&bytes)
}

fn default_path() -> io::Result<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("runepaper/control.sock"))
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR must be an absolute path"))
}

fn private_dir(path: &Path) -> io::Result<File> {
    let created = match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e),
    };
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    if created {
        dir.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    let m = dir.metadata()?;
    if m.uid() != uid() || m.mode() & 0o7777 != 0o700 {
        return Err(io::Error::other(
            "Control directory must be owned by you with mode 0700",
        ));
    }
    Ok(dir)
}

fn socket_identity(path: &Path) -> io::Result<(u64, u64)> {
    let m = path.symlink_metadata()?;
    if !m.file_type().is_socket() || m.uid() != uid() {
        return Err(io::Error::other("Control path is not an owned Unix socket"));
    }
    Ok((m.dev(), m.ino()))
}

struct Endpoint {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
    _dir: File,
}

impl Endpoint {
    fn bind(path: &Path) -> io::Result<Self> {
        let dir = private_dir(
            path.parent()
                .ok_or_else(|| io::Error::other("Missing control directory"))?,
        )?;
        // Hold a directory lock for the endpoint lifetime. Use a pinned path
        // for every mutation, even if the public name is later replaced.
        dir.try_lock().map_err(io::Error::from)?;
        let local = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(
            path.file_name()
                .ok_or_else(|| io::Error::other("Missing socket name"))?,
        );
        match socket_identity(&local) {
            Ok(identity) => {
                // Use a nonblocking probe: a full listen backlog is not stale.
                match nonblocking_connect(&local) {
                    Err(e)
                        if e.kind() == io::ErrorKind::ConnectionRefused
                            && socket_identity(&local)? == identity =>
                    {
                        fs::remove_file(&local)?
                    }
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "Control endpoint may still be live",
                        ));
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&local)?;
        let endpoint = Self {
            listener,
            identity: socket_identity(&local)?,
            path: local,
            _dir: dir,
        };
        fs::set_permissions(&endpoint.path, fs::Permissions::from_mode(0o600))?;
        endpoint.listener.set_nonblocking(true)?;
        Ok(endpoint)
    }
}

fn nonblocking_connect(path: &Path) -> io::Result<UnixStream> {
    use std::os::{fd::FromRawFd, unix::ffi::OsStrExt};
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: zero is valid for every field of sockaddr_un.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= addr.sun_path.len() {
        return Err(io::Error::other("Control socket path is too long"));
    }
    addr.sun_family = libc::AF_UNIX as _;
    for (dst, &src) in addr.sun_path.iter_mut().zip(bytes) {
        *dst = src as _;
    }
    // SAFETY: creates an independent descriptor; addr is fully initialized.
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
    if unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&addr as *const libc::sockaddr_un).cast(),
            std::mem::size_of_val(&addr) as _,
        )
    } == 0
    {
        Ok(UnixStream::from(fd))
    } else {
        Err(io::Error::last_os_error())
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if socket_identity(&self.path).ok() == Some(self.identity) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn authorize(stream: &UnixStream, expected_uid: u32) -> io::Result<()> {
    if peer_uid(stream)? != expected_uid {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn connection(
    mut stream: UnixStream,
    stop: &AtomicBool,
    dispatch: impl FnOnce(Request, Reply),
) -> io::Result<()> {
    authorize(&stream, uid())?;
    let result = line(&stream, MAX_REQUEST, READ)
        .and_then(|bytes| serde_json::from_slice::<Request>(&bytes).map_err(Into::into));
    let reply = match result {
        Ok(req) if !stop.load(Ordering::Acquire) => {
            let (send, receive) = mpsc::sync_channel(1);
            dispatch(req, send);
            let deadline = Instant::now() + ACTION;
            loop {
                match receive.recv_timeout(Duration::from_millis(100)) {
                    Ok(value) => break value,
                    Err(mpsc::RecvTimeoutError::Timeout)
                        if !stop.load(Ordering::Acquire) && Instant::now() < deadline =>
                    {
                        ()
                    }
                    _ => {
                        break error(
                            "ResponseUnavailable",
                            "No completion received. Check status before retrying.",
                        );
                    }
                }
            }
        }
        Ok(_) => error("Stopping", "RunePaper is stopping."),
        Err(e) => error("InvalidRequest", e),
    };
    write(&mut stream, &reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn control_protocol_accepts_only_the_fixed_command_vocabulary() {
        for command in [
            Command::Status,
            Command::Next,
            Command::Prev,
            Command::Scene {
                name: "One ☃".into(),
            },
            Command::Pause,
            Command::Resume,
            Command::TogglePause,
            Command::ColorRoll {
                seed: Some(u64::MAX),
            },
            Command::ColorUndo,
            Command::Remash { seed: None },
            Command::Undo,
        ] {
            let request = Request {
                monitor: Some("DP-2".into()),
                command,
            };
            let bytes = serde_json::to_vec(&request).unwrap();
            let back = serde_json::from_slice::<Request>(&bytes).unwrap();
            assert_eq!(serde_json::to_vec(&back).unwrap(), bytes);
        }
        for invalid in [
            r#"{"command":{"op":"scene"}}"#,
            r#"{"command":{"op":"execute","path":"/bin/sh"}}"#,
            r#"{"command":{"op":"status"},"path":"/hidden"}"#,
            r#"{"command":{"op":"status","path":"/hidden"}}"#,
            r#"{"command":{"op":"color-roll","args":{"seed":-1}}}"#,
            r#"{"command":{"op":"resume"},"monitor":"A","monitor":"B"}"#,
        ] {
            assert!(
                serde_json::from_str::<Request>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn private_endpoint_removes_stale_socket_but_never_live_or_linked_entries() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("private/control.sock");
        let dir = p.parent().unwrap();
        let endpoint = Endpoint::bind(&p).unwrap();
        assert_eq!(dir.metadata().unwrap().mode() & 0o7777, 0o700);
        assert_eq!(p.symlink_metadata().unwrap().mode() & 0o7777, 0o600);
        assert!(Endpoint::bind(&p).is_err());
        assert!(UnixStream::connect(&p).is_ok());
        drop(endpoint);
        assert!(!p.exists());
        let foreign = UnixListener::bind(&p).unwrap();
        let initial = socket_identity(&p).unwrap();
        assert!(Endpoint::bind(&p).is_err());
        assert_eq!(socket_identity(&p).unwrap(), initial);
        drop(foreign);
        drop(Endpoint::bind(&p).unwrap());
        assert!(!p.exists());
        let keep = root.path().join("keep");
        fs::write(&keep, "untouched").unwrap();
        symlink(&keep, &p).unwrap();
        assert!(Endpoint::bind(&p).is_err());
        assert!(p.is_symlink());
        let directory_alias = root.path().join("alias");
        symlink(dir, &directory_alias).unwrap();
        assert!(Endpoint::bind(&directory_alias.join("different.sock")).is_err());
        assert_eq!(fs::read_to_string(&keep).unwrap(), "untouched");
    }

    #[test]
    fn kernel_peer_credentials_and_request_limits_keep_the_next_client_responsive() {
        let (one, two) = UnixStream::pair().unwrap();
        assert_eq!(peer_uid(&one).unwrap(), uid());
        assert_eq!(peer_uid(&two).unwrap(), uid());
        assert!(authorize(&one, uid()).is_ok());
        assert_eq!(
            authorize(&two, uid().wrapping_add(1)).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("private/control.sock");
        let stop = Arc::new(AtomicBool::new(false));
        let server = start(&p, stop.clone(), |req, tx| {
            assert!(matches!(req.command, Command::Status));
            tx.send(json!({"ok":true})).unwrap();
        })
        .unwrap();
        let mut half = UnixStream::connect(&p).unwrap();
        half.write_all(b"{").unwrap();
        let mut other = UnixStream::connect(&p).unwrap();
        other
            .write_all(b"{\"command\":{\"op\":\"status\"}}\n")
            .unwrap();
        let recv = |s| {
            serde_json::from_slice::<Value>(&line(s, MAX_RESPONSE, Duration::from_secs(3)).unwrap())
                .unwrap()
        };
        assert_eq!(recv(&other)["ok"], true);
        let mut huge = UnixStream::connect(&p).unwrap();
        huge.write_all(&vec![b' '; MAX_REQUEST + 1]).unwrap();
        assert_eq!(recv(&huge)["error"]["code"], "InvalidRequest");
        assert_eq!(recv(&half)["error"]["code"], "InvalidRequest");
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn a_full_listen_queue_cannot_block_the_client_connect() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("busy.sock");
        let listener = UnixListener::bind(&path).unwrap();
        // On Linux, backlog zero permits one queued connection.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let queued = nonblocking_connect(&path).unwrap();
        assert_eq!(
            nonblocking_connect(&path).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(queued);
    }
}

pub fn start(
    path: &Path,
    stop: Arc<AtomicBool>,
    dispatch: impl Fn(Request, Reply) + Send + Sync + 'static,
) -> io::Result<JoinHandle<()>> {
    let endpoint = Endpoint::bind(path)?;
    let dispatch = Arc::new(dispatch);
    thread::Builder::new()
        .name("runepaper-control".into())
        .spawn(move || {
            let mut clients: Vec<JoinHandle<()>> = Vec::new();
            while !stop.load(Ordering::Acquire) {
                clients.retain(|worker| !worker.is_finished());
                if clients.len() < 8 {
                    match endpoint.listener.accept() {
                        Ok((stream, _)) => {
                            let stop = stop.clone();
                            let dispatch = dispatch.clone();
                            if let Ok(worker) = thread::Builder::new()
                                .name("runepaper-control-client".into())
                                .spawn(move || {
                                    let _ = connection(stream, &stop, |request, reply| {
                                        dispatch(request, reply)
                                    });
                                })
                            {
                                clients.push(worker);
                            }
                            continue;
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                        Err(e) => {
                            eprintln!("RunePaper control: {e}");
                            break;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(15));
            }
            drop(endpoint);
            for client in clients {
                let _ = client.join();
            }
        })
}

pub fn path(runtime: &Path) -> PathBuf {
    runtime.join("runepaper/control.sock")
}

static TERM_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn term_requested(_: libc::c_int) {
    TERM_REQUESTED.store(true, Ordering::Relaxed);
}

pub fn terminate_with_app(
    ui: rune::AppHandle<crate::Settings>,
    stop: Arc<AtomicBool>,
) -> io::Result<JoinHandle<()>> {
    let worker = thread::Builder::new()
        .name("runepaper-terminate".into())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                if TERM_REQUESTED.load(Ordering::Relaxed) {
                    ui.quit();
                    return;
                }
                thread::sleep(Duration::from_millis(30));
            }
        })?;
    // SAFETY: the handler only sets a lock-free flag. A second SIGTERM can
    // still terminate the process if graceful shutdown is blocked.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = term_requested as *const () as usize;
        action.sa_flags = libc::SA_RESETHAND;
        libc::sigemptyset(&mut action.sa_mask);
        if libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(worker)
}

const HELP: &str = "runepaper-ctl [--monitor NAME] [--socket PATH] <command>\nCommands: status [--json], next, prev, scene NAME, pause, resume, toggle-pause, color-roll [SEED], color-undo, remash [SEED], undo";

pub fn cli(args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = args.peekable();
    let mut socket = None;
    let mut monitor = None;
    let mut json_output = false;
    while let Some(arg) = args.peek().and_then(|value| value.to_str()) {
        match arg {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--socket" => {
                args.next();
                socket = Some(PathBuf::from(args.next().ok_or("Missing --socket path")?));
            }
            "--monitor" => {
                args.next();
                monitor = Some(
                    args.next()
                        .ok_or("Missing --monitor name")?
                        .into_string()
                        .map_err(|_| "Monitor must be UTF-8")?,
                );
            }
            _ => break,
        }
    }
    let command = args.next();
    let seed = |arg: Option<OsString>| {
        arg.map(|v| {
            v.to_str()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or("Seed must be an unsigned 64-bit decimal integer")
        })
        .transpose()
    };
    let command = match command.as_deref().and_then(|s| s.to_str()) {
        Some("status") => {
            if args.peek().is_some_and(|arg| arg == "--json") {
                args.next();
                json_output = true;
            }
            Command::Status
        }
        Some("next") => Command::Next,
        Some("prev") => Command::Prev,
        Some("scene") => Command::Scene {
            name: args
                .next()
                .ok_or("Missing exact scene name")?
                .into_string()
                .map_err(|_| "Scene name must be UTF-8")?,
        },
        Some("pause") => Command::Pause,
        Some("resume") => Command::Resume,
        Some("toggle-pause") => Command::TogglePause,
        Some("color-roll") => Command::ColorRoll {
            seed: seed(args.next())?,
        },
        Some("color-undo") => Command::ColorUndo,
        Some("remash") => Command::Remash {
            seed: seed(args.next())?,
        },
        Some("undo") => Command::Undo,
        _ => return Err(HELP.into()),
    };
    if args.next().is_some() {
        return Err(HELP.into());
    }
    let request = Request { monitor, command };
    let bytes = serde_json::to_vec(&request)?;
    if bytes.len() > MAX_REQUEST {
        return Err("Control request is too long".into());
    }
    let path = socket.map_or_else(default_path, Ok)?;
    socket_identity(&path)?;
    let mut stream = nonblocking_connect(&path).map_err(|e| {
        if e.kind() == io::ErrorKind::WouldBlock {
            io::Error::new(e.kind(), "RunePaper control socket is busy. Try again.")
        } else {
            e
        }
    })?;
    stream.set_nonblocking(false)?;
    if peer_uid(&stream)? != uid() {
        return Err("Control server is not owned by you".into());
    }
    write(&mut stream, &request)?;
    let result: Value = serde_json::from_slice(&line(&stream, MAX_RESPONSE, ACTION + READ)?)?;
    if result["ok"] != true {
        println!("{result}");
        return Err(result["error"]["code"]
            .as_str()
            .unwrap_or("Control command failed")
            .to_owned()
            .into());
    }
    if json_output {
        println!("{result}");
    } else if matches!(request.command, Command::Status) {
        println!(
            "{} (Quiet: {})",
            result["playback"].as_str().unwrap_or("unknown"),
            result["quiet"].as_str().unwrap_or("unknown")
        );
        if let Some(monitors) = result["monitors"].as_object() {
            for (name, status) in monitors {
                println!("{name}: {status}");
            }
        }
    } else if let Some(message) = result["message"].as_str() {
        println!("{message}");
    }
    Ok(())
}
