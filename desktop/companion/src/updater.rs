// SPDX-License-Identifier: GPL-3.0-only
//! Explicitly configured external updater; checking and staging never restart playback.
use std::{
    ffi::OsString,
    io::{self, Read},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Debug, Default, PartialEq, Eq)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Updating,
    RestartReady(String),
    Restarting,
    Error(String),
}

impl UpdateState {
    pub fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Updating | Self::Restarting)
    }
}

#[derive(Clone, Copy)]
pub enum Request {
    Check,
    Install,
}

pub fn discover(cli: Option<PathBuf>, env: Option<OsString>) -> Option<PathBuf> {
    crate::native::discover("runepaper-update", cli, env.map(PathBuf::from), None)
}

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
const RESTART_TIMEOUT: Duration = Duration::from_secs(5);
const STREAM_LIMIT: usize = 8 * 1024; // 16 KiB total retained across both streams.

fn command(bin: &Path) -> Command {
    // Inherit the launcher environment, including RUNEPAPER_RUNNING_SET if set.
    let mut cmd = Command::new(bin);
    cmd.stdin(Stdio::null()).env_remove("RUNEPAPER_RUNNING_EXE");
    if let Ok(exe) = std::env::current_exe() {
        cmd.env("RUNEPAPER_RUNNING_EXE", exe);
    }
    cmd
}

#[derive(Debug, PartialEq, Eq)]
pub enum Restart {
    Queued,
    Standalone,
}

pub fn restart(bin: &Path) -> Result<Restart, String> {
    // Let the helper finish its handoff before we decide whether to quit. Do
    // not set a parent-death signal: systemd may signal this app before the
    // helper has returned from requesting the restart.
    let output = run(bin, &["--restart-tray"], None, RESTART_TIMEOUT)
        .map_err(|e| e.to_string())
        .and_then(success)?;
    Ok(
        if first_line(&output.stdout.text()) == Some("RESTART_QUEUED") {
            Restart::Queued
        } else {
            Restart::Standalone
        },
    )
}

#[derive(Default)]
struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Capture {
    fn drain(&mut self, pipe: &mut impl Read) -> io::Result<()> {
        let mut buf = [0; 4096];
        // Drain even after the capture is full, but bound work per iteration
        // so a noisy helper can't delay timeout, Quit or reading the other pipe.
        for _ in 0..32 {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let retain = n.min(STREAM_LIMIT - self.bytes.len());
                    self.bytes.extend_from_slice(&buf[..retain]);
                    self.truncated |= retain < n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn text(&self) -> std::borrow::Cow<'_, str> {
        let mut bytes = self.bytes.as_slice();
        if self.truncated {
            // A truncated line must not be mistaken for a valid reply.
            let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            bytes = &bytes[..end];
        }
        String::from_utf8_lossy(bytes)
    }
}

struct Output {
    status: ExitStatus,
    stdout: Capture,
    stderr: Capture,
}

fn run(
    bin: &Path,
    args: &[&str],
    stop: Option<&AtomicBool>,
    timeout: Duration,
) -> io::Result<Output> {
    let check_stop = || {
        if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Cancelled on Quit",
            ))
        } else {
            Ok(())
        }
    };
    check_stop()?;
    let deadline = Instant::now() + timeout;
    let mut cmd = command(bin);
    if stop.is_some() {
        crate::native::protect_child(&mut cmd);
    }
    let mut child = cmd
        .args(args)
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut reaped = false;
    let output = (|| {
        let mut out = child.stdout.take().expect("piped stdout");
        let mut err = child.stderr.take().expect("piped stderr");
        crate::validator::nonblocking(&out)?;
        crate::validator::nonblocking(&err)?;
        let mut stdout = Capture::default();
        let mut stderr = Capture::default();
        loop {
            check_stop()?;
            if Instant::now() >= deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Updater timed out"));
            }
            if let Some(status) = child.try_wait()? {
                reaped = true;
                // Read the last buffered output without waiting for EOF from
                // descendants that may have inherited the pipes.
                stdout.drain(&mut out)?;
                stderr.drain(&mut err)?;
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            stdout.drain(&mut out)?;
            stderr.drain(&mut err)?;
            std::thread::sleep(Duration::from_millis(10));
        }
    })();
    if !reaped {
        // The unreaped leader still owns the process group ID. Kill the group
        // before waiting so a stalled updater's ordinary subprocesses stop too.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        let _ = child.kill();
        let _ = child.wait();
    }
    output
}

fn concise(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn reply(text: &str) -> UpdateState {
    let line = first_line(text).unwrap_or_default();
    let (tag, summary) = line.split_once(' ').unwrap_or((line, ""));
    match tag {
        "UP_TO_DATE" if summary.is_empty() => UpdateState::UpToDate,
        "UPDATE_AVAILABLE" => UpdateState::Available(concise(summary)),
        "RESTART_READY" => UpdateState::RestartReady(concise(summary)),
        _ => UpdateState::Error("Unexpected response from updater.".into()),
    }
}

fn success(output: Output) -> Result<Output, String> {
    if output.status.success() {
        return Ok(output);
    }
    let detail = first_line(&output.stderr.text()).map_or_else(String::new, concise);
    if detail.is_empty() {
        Err(format!("Updater failed ({}).", output.status))
    } else {
        Err(format!("Updater failed: {detail}"))
    }
}

fn check(bin: &Path, stop: &AtomicBool, timeout: Duration) -> UpdateState {
    match run(bin, &["--check"], Some(stop), timeout)
        .map_err(|e| e.to_string())
        .and_then(success)
    {
        Ok(output) => reply(&output.stdout.text()),
        Err(message) => UpdateState::Error(message),
    }
}

pub fn perform(bin: &Path, request: Request, stop: &AtomicBool) -> UpdateState {
    match request {
        Request::Check => check(bin, stop, CHECK_TIMEOUT),
        Request::Install => {
            match run(bin, &[], Some(stop), INSTALL_TIMEOUT)
                .map_err(|e| e.to_string())
                .and_then(success)
            {
                // A successful install may have changed only programs other
                // than RunePaper. The check knows which version is running.
                Ok(_) => check(bin, stop, CHECK_TIMEOUT),
                Err(message) => UpdateState::Error(message),
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn mock(root: &Path, body: &str) -> PathBuf {
    use std::{fs, os::unix::fs::PermissionsExt};
    let bin = root.join("runepaper-update");
    let python = include_str!("controller/mock_renderer.py")
        .lines()
        .next()
        .unwrap();
    fs::write(&bin, format!("{python}\n{body}")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    bin
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};

    #[test]
    fn explicit_discovery_accepts_only_executable_files_and_never_uses_path() {
        let root = tempfile::tempdir().unwrap();
        let bin = mock(root.path(), "");
        // The same helper in a search path would be found by native discovery.
        assert_eq!(
            crate::native::discover(
                "runepaper-update",
                None,
                None,
                Some(root.path().as_os_str())
            ),
            Some(bin.clone())
        );
        assert_eq!(discover(None, None), None);
        assert_eq!(discover(None, Some("".into())), None);
        assert_eq!(discover(None, Some(bin.clone().into())), Some(bin.clone()));
        assert_eq!(
            discover(Some(bin.clone()), Some("".into())),
            Some(bin.clone())
        );
        assert_eq!(
            discover(Some(root.path().into()), Some(bin.clone().into())),
            None
        );
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(discover(Some(bin), None), None);
    }

    #[test]
    fn only_first_nonempty_check_line_counts_and_summaries_are_bounded() {
        assert_eq!(reply("\n \r\nUP_TO_DATE\r\nother"), UpdateState::UpToDate);
        assert_eq!(
            reply("UPDATE_AVAILABLE runepaper, paperdrop"),
            UpdateState::Available("runepaper, paperdrop".into())
        );
        assert_eq!(
            reply("UPDATE_AVAILABLE"),
            UpdateState::Available(String::new())
        );
        assert_eq!(
            reply("RESTART_READY"),
            UpdateState::RestartReady(String::new())
        );
        assert_eq!(
            reply(&format!("RESTART_READY \u{1b}{}", "é".repeat(121))),
            UpdateState::RestartReady("é".repeat(120))
        );
        for text in [
            "",
            "noise\nUP_TO_DATE",
            "UP_TO_DATE summary",
            "UPDATE_AVAILABLE_EXTRA",
        ] {
            assert!(matches!(reply(text), UpdateState::Error(_)), "{text:?}");
        }
    }

    #[test]
    fn check_passes_current_exe_and_drains_noisy_output_without_accepting_failure() {
        let root = tempfile::tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let bin = mock(
            root.path(),
            &format!(
                r#"
import os, sys
assert sys.argv[1:] == ['--check']
assert os.environ['RUNEPAPER_RUNNING_EXE'] == {exe:?}
assert not sys.stdin.read(1)
print('UP_TO_DATE', flush=True)
sys.stdout.write('x'*250000)
sys.stderr.write('y'*250000)
"#
            ),
        );
        let stop = AtomicBool::new(false);
        let capture = run(&bin, &["--check"], Some(&stop), CHECK_TIMEOUT).unwrap();
        assert!(capture.status.success());
        assert_eq!(
            capture.stdout.bytes.len() + capture.stderr.bytes.len(),
            16 * 1024
        );
        assert_eq!(reply(&capture.stdout.text()), UpdateState::UpToDate);
        mock(
            root.path(),
            "import sys\nprint('UP_TO_DATE')\nprint('offline', file=sys.stderr)\nsys.exit(3)",
        );
        assert_eq!(
            perform(&bin, Request::Check, &stop),
            UpdateState::Error("Updater failed: offline".into())
        );
        mock(root.path(), "print('unexpected output')");
        assert!(matches!(
            perform(&bin, Request::Check, &stop),
            UpdateState::Error(_)
        ));
    }

    #[test]
    fn install_has_no_arguments_and_follows_up_without_restarting() {
        let root = tempfile::tempdir().unwrap();
        let bin = mock(
            root.path(),
            r#"
import pathlib, sys
root = pathlib.Path(__file__).parent
mode = (root/'mode').read_text()
if sys.argv[1:] == ['--check']:
    assert (root/'staged').exists()
    if mode == 'check-error':
        print('offline after install', file=sys.stderr)
        sys.exit(3)
    print({'ready': 'RESTART_READY new release', 'available': 'UPDATE_AVAILABLE paperdrop'}.get(mode, 'UP_TO_DATE'))
else:
    assert not sys.argv[1:]
    assert not (root/'staged').exists()
    if mode == 'failure': sys.exit(7)
    (root/'staged').touch()
    print('installed release')
"#,
        );
        for (mode, expected) in [
            ("ready", UpdateState::RestartReady("new release".into())),
            ("available", UpdateState::Available("paperdrop".into())),
            ("up-to-date", UpdateState::UpToDate),
            (
                "check-error",
                UpdateState::Error("Updater failed: offline after install".into()),
            ),
            (
                "failure",
                UpdateState::Error("Updater failed (exit status: 7).".into()),
            ),
        ] {
            fs::write(root.path().join("mode"), mode).unwrap();
            assert_eq!(
                perform(&bin, Request::Install, &AtomicBool::new(false)),
                expected
            );
            if mode != "failure" {
                fs::remove_file(root.path().join("staged")).unwrap();
            }
        }
    }

    fn stalled(root: &Path) -> PathBuf {
        mock(
            root,
            r#"
import os, pathlib, signal
signal.signal(signal.SIGTERM, signal.SIG_IGN)
root = pathlib.Path(__file__).parent
(root/'pending').write_text(str(os.getpid()))
(root/'pending').rename(root/'pid')
signal.pause()
"#,
        )
    }

    #[test]
    fn timeout_kills_and_reaps_stalled_updater() {
        let root = tempfile::tempdir().unwrap();
        let bin = stalled(root.path());
        assert_eq!(
            check(&bin, &AtomicBool::new(false), Duration::from_millis(350)),
            UpdateState::Error("Updater timed out".into())
        );
        let pid = fs::read_to_string(root.path().join("pid")).unwrap();
        assert!(!Path::new("/proc").join(pid).exists());
    }

    #[test]
    fn restart_timeout_kills_and_reaps_its_helper() {
        let root = tempfile::tempdir().unwrap();
        let bin = stalled(root.path());
        let result = run(&bin, &["--restart-tray"], None, Duration::from_millis(350));
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::TimedOut));
        let pid = fs::read_to_string(root.path().join("pid")).unwrap();
        assert!(!Path::new("/proc").join(pid).exists());
    }

    #[test]
    fn quit_waits_for_stalled_check_and_install_to_be_reaped_in_under_500ms() {
        for request in [Request::Check, Request::Install] {
            let root = tempfile::tempdir().unwrap();
            let bin = stalled(root.path());
            let (alive, quit_workers) = std::sync::mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let stopping = stop.clone();
            let worker_bin = bin.clone();
            let worker = std::thread::spawn(move || {
                let _alive = alive;
                assert_eq!(
                    perform(&worker_bin, request, &stopping),
                    UpdateState::Error("Cancelled on Quit".into())
                );
            });
            let started = Instant::now();
            let pid = loop {
                if let Ok(pid) = fs::read_to_string(root.path().join("pid")) {
                    break pid;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(3),
                    "helper did not start"
                );
                std::thread::sleep(Duration::from_millis(5));
            };
            let mut s = crate::Settings {
                updater: Some(bin),
                quit_workers: Some(quit_workers),
                stop,
                ..Default::default()
            };
            let began = Instant::now();
            crate::quit(&mut s);
            assert!(began.elapsed() < Duration::from_millis(500));
            assert!(!Path::new("/proc").join(pid).exists());
            worker.join().unwrap();
        }
    }
}
