//! Hand a Library directory to the desktop's default file browser.
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Browser {
    pending: bool,
    pub notice: String,
}

impl Browser {
    pub fn open(&mut self, folder: PathBuf, done: impl FnOnce(String) + Send + 'static) {
        // The package supplies an absolute executable path. Do not look on PATH.
        let gio = std::env::var_os("PAPERTOY_FILE_BROWSER").map(PathBuf::from);
        self.start(folder, gio, done);
    }

    fn start(
        &mut self,
        folder: PathBuf,
        gio: Option<PathBuf>,
        done: impl FnOnce(String) + Send + 'static,
    ) {
        if self.pending {
            return;
        }
        self.notice = format!("Asking the file browser to open {}…", folder.display());
        match thread::Builder::new()
            .name("papertoy-file-browser".into())
            .spawn(move || done(handoff(&folder, gio.as_deref(), TIMEOUT)))
        {
            Ok(_) => self.pending = true,
            Err(error) => {
                self.notice = format!("Could not start the file browser request: {error}")
            }
        }
    }

    pub fn finish(&mut self, notice: String) {
        self.pending = false;
        self.notice = notice;
    }
}

fn handoff(folder: &Path, gio: Option<&Path>, timeout: Duration) -> String {
    let path = folder.display();
    if !folder.is_absolute() {
        return format!("Cannot open {path}: expected an absolute Library folder path.");
    }
    match fs::metadata(folder) {
        Ok(info) if info.is_dir() => (),
        Ok(_) => return format!("Cannot open {path}: it is not a folder."),
        Err(error) => return format!("Cannot open Library folder {path}: {error}"),
    }
    handoff_target(
        folder.as_os_str(),
        &path.to_string(),
        "file browser",
        gio,
        timeout,
    )
}

pub(crate) fn open_uri(
    uri: &'static str,
    done: impl FnOnce(String) + Send + 'static,
) -> std::io::Result<()> {
    let gio = std::env::var_os("PAPERTOY_FILE_BROWSER").map(PathBuf::from);
    thread::Builder::new()
        .name("papertoy-uri-opener".into())
        .spawn(move || {
            done(handoff_target(
                OsStr::new(uri),
                uri,
                "web browser",
                gio.as_deref(),
                TIMEOUT,
            ))
        })?;
    Ok(())
}

fn handoff_target(
    target: &OsStr,
    path: &str,
    browser: &str,
    gio: Option<&Path>,
    timeout: Duration,
) -> String {
    let Some(gio) = gio.filter(|p| p.is_absolute()) else {
        return format!(
            "The {browser} opener unavailable. Start PaperToy with its packaged launcher."
        );
    };
    let mut child = match Command::new(gio)
        .args(["open", "--"])
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return format!("Could not launch the {browser} opener for {path}: {error}");
        }
    };
    let start = Instant::now();
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return format!("Sent {path} to the system {browser}.");
            }
            Ok(Some(status)) => {
                return format!(
                    "Could not open {path} in the {browser} ({status}). Check your default {browser}."
                );
            }
            Ok(None) if start.elapsed() < timeout => thread::sleep(Duration::from_millis(50)),
            Ok(None) => break format!("The {browser} opener timed out for {path}. Try again."),
            Err(error) => {
                break format!("Could not check the {browser} opener for {path}: {error}");
            }
        }
    };
    // Dropping Child alone doesn't reap it. This worker owns it until exit;
    // a slow desktop session never makes the UI or catalog wait for it.
    let _ = child.kill();
    let _ = child.wait();
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};

    fn stub(dir: &Path, body: &str) -> PathBuf {
        let sh = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|bin| bin.join("sh"))
            .find(|sh| sh.is_absolute() && sh.is_file())
            .expect("test needs sh");
        let stub = dir.join("receiver");
        fs::write(&stub, format!("#!{}\n{body}\n", sh.display())).unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        stub
    }

    #[test]
    fn sends_one_literal_directory_argument_without_writing_to_it() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join(std::ffi::OsStr::from_bytes(
            b"-a b;$(echo command) #?%\n\xff",
        ));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a.glsl"), b"untouched").unwrap();
        let gio = stub(tmp.path(), r#"printf '%s\0' "$@" > "$0.args""#);
        assert!(handoff(&folder, Some(&gio), TIMEOUT).starts_with("Sent "));
        let mut expected = b"open\0--\0".to_vec();
        expected.extend(folder.as_os_str().as_bytes());
        expected.push(0);
        assert_eq!(fs::read(gio.with_extension("args")).unwrap(), expected);
        assert_eq!(fs::read(folder.join("a.glsl")).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }

    #[test]
    fn missing_or_non_directory_target_does_not_create_anything_or_call_opener() {
        let tmp = tempfile::tempdir().unwrap();
        let gio = stub(tmp.path(), r#"printf 'called' > "$0.args""#);
        let missing = tmp.path().join("missing/library");
        let file = tmp.path().join("not-a-folder");
        fs::write(&file, b"untouched").unwrap();
        assert!(handoff(&missing, Some(&gio), TIMEOUT).starts_with("Cannot open Library folder "));
        assert!(!missing.parent().unwrap().exists());
        assert!(handoff(&file, Some(&gio), TIMEOUT).contains("it is not a folder"));
        assert_eq!(fs::read(&file).unwrap(), b"untouched");
        assert!(!gio.with_extension("args").exists());
    }

    #[test]
    fn reports_unavailable_opener_missing_executable_and_failed_handoff() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        assert!(handoff(folder, None, TIMEOUT).contains("opener unavailable"));
        assert!(handoff(folder, Some(Path::new("gio")), TIMEOUT).contains("opener unavailable"));
        assert!(
            handoff(folder, Some(&folder.join("missing-gio")), TIMEOUT)
                .contains("Could not launch")
        );
        let gio = stub(folder, "exit 17");
        let notice = handoff(folder, Some(&gio), TIMEOUT);
        assert!(notice.contains("exit status: 17") && notice.contains("default file browser"));
    }

    #[test]
    fn ignores_overlapping_requests_and_can_retry_after_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().to_owned();
        let mut browser = Browser::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let failed = tx.clone();
        browser.start(folder.clone(), None, move |notice| {
            failed.send(notice).unwrap()
        });
        let overlapping = tx.clone();
        browser.start(folder.clone(), None, move |_| {
            overlapping.send("overlapping".into()).unwrap()
        });
        assert!(browser.notice.starts_with("Asking "));
        browser.finish(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert!(browser.notice.contains("opener unavailable"));
        let gio = stub(tmp.path(), "exit 0");
        browser.start(folder, Some(gio), move |notice| tx.send(notice).unwrap());
        browser.finish(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert!(browser.notice.starts_with("Sent "));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn reaps_an_opener_that_does_not_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let gio = stub(tmp.path(), r#"printf '%s' "$$" > "$0.pid"; exec sleep 60"#);
        let notice = handoff(tmp.path(), Some(&gio), Duration::from_millis(500));
        assert!(notice.contains("timed out"));
        let pid = fs::read_to_string(gio.with_extension("pid")).unwrap();
        assert!(!Path::new("/proc").join(pid).exists());
    }
}
