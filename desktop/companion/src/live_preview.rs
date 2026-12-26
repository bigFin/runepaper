//! A single cancellable sandbox, driven by the latest visible Library choice.
use crate::settings::Settings;
use crate::validator::{PREVIEW_HEIGHT, PREVIEW_WIDTH, nonblocking};
use rune::AppHandle;
use std::{
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

const HEADER: &[u8] = b"papertoy-live/1 384 216 rgba8\n";
const METER_HEADER: &[u8] = b"papertoy-live/2 384 216 rgba8 meter8\n";
const PARAM_DEBOUNCE: Duration = Duration::from_millis(180);
const FRAME: usize = PREVIEW_WIDTH as usize * PREVIEW_HEIGHT as usize * 4;
const FRAME_TIMEOUT: Duration = Duration::from_secs(8);
const CANCEL_POLL_MS: i32 = 8;
pub(crate) const EDIT_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Document {
    Library(PathBuf),
    Snapshot(PathBuf, papertoy_profile_store::BundleRef),
    Community(&'static str),
    Pipes(PathBuf, papertoy_profile_store::Engine),
    Drop(PathBuf, papertoy_profile_store::Engine),
    PaperX(PathBuf, papertoy_profile_store::Engine, bool),
    Shadertoy { id: String, digest: blake3::Hash },
    New,
}
impl Document {
    pub(super) fn is_native(&self) -> bool {
        matches!(self, Self::Pipes(..) | Self::Drop(..) | Self::PaperX(..))
    }

    fn native_command(&self) -> io::Result<Option<(Command, &'static [u8])>> {
        let (bin, args, header, beat): (_, _, &[u8], _) = match self {
            Self::Drop(bin, engine) => (
                bin,
                crate::drop::style_at(bin, engine)?,
                b"paperdrop-live/1 384 216 rgba8\n",
                true,
            ),
            Self::Pipes(bin, engine) => (
                bin,
                crate::pipes::style(engine)?,
                b"paperpipes-live/1 384 216 rgba8\n",
                false,
            ),
            Self::PaperX(bin, engine, test_beat) => (
                bin,
                crate::paperx::style(engine)?.to_vec(),
                crate::paperx::PREVIEW_HEADER,
                *test_beat,
            ),
            _ => return Ok(None),
        };
        let mut command = Command::new(bin);
        crate::native::headless(&mut command);
        command
            .args([
                "--preview-live",
                "--width",
                "384",
                "--height",
                "216",
                "--fps",
                "20",
            ])
            .args(beat.then_some("--test-beat"))
            .args(args);
        Ok(Some((command, header)))
    }
    pub fn read(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Library(path) => crate::wire::read_library_source(path)
                .map_err(|e| format!("Cannot read the shader for preview: {e}.")),
            Self::Snapshot(dir, reference) => crate::wire::read_snapshot(dir, reference),
            _ => Err("No shader source for preview.".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Silent,
    TestBeat { params_hex: String, channel0: bool },
}

pub struct Frame {
    pub pixels: Vec<u8>,
    pub meter: Option<[u8; 8]>,
}

// One Arc per generation, distinct from the document whose frame can be kept.
pub struct Generation {
    pub document: Document,
    pub mode: Mode,
    source: Option<Arc<[u8]>>,
    ready_at: Instant,
}

type Desired = Arc<Mutex<Option<Arc<Generation>>>>;
type Update = (Arc<Generation>, Result<Frame, String>);

pub struct Control {
    desired: Desired,
    wake: SyncSender<()>,
    pub(super) supports_glsl: bool,
}

impl Control {
    pub(super) fn channel() -> (Self, Receiver<()>) {
        let (wake, rx) = sync_channel(1);
        (
            Self {
                desired: Default::default(),
                wake,
                supports_glsl: true,
            },
            rx,
        )
    }

    pub fn set(&self, target: Option<(Document, Option<&[u8]>, Mode)>) -> Option<Arc<Generation>> {
        let mut desired = self.desired.lock().unwrap();
        let active = desired
            .as_deref()
            .map(|g| (&g.document, g.source.as_deref(), &g.mode));
        let incoming = target
            .as_ref()
            .map(|(document, source, mode)| (document, *source, mode));
        if active != incoming {
            *desired = target.map(|(document, source, mode)| {
                let params_only = active.is_some_and(|(doc, bytes, previous)| {
                    doc == &document
                        && bytes == source
                        && matches!(
                            (previous, &mode),
                            (Mode::TestBeat { .. }, Mode::TestBeat { .. })
                        )
                });
                let native = document.is_native();
                Arc::new(Generation {
                    document,
                    mode,
                    source: source.map(Arc::from),
                    ready_at: Instant::now()
                        + if params_only {
                            PARAM_DEBOUNCE
                        } else if source.is_some() || native {
                            EDIT_DEBOUNCE
                        } else {
                            Duration::ZERO
                        },
                })
            });
            self.wake();
        }
        desired.clone()
    }

    pub fn wake(&self) {
        let _ = self.wake.try_send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn paperx_only_accepts_exact_header_and_complete_opaque_rgba_frames() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("paperx");
        let shebang = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        let (control, _) = Control::channel();
        let generation = control
            .set(Some((
                Document::PaperX(
                    bin.clone(),
                    crate::paperx::fixture("glmatrix").engine,
                    false,
                ),
                None,
                Mode::Silent,
            )))
            .unwrap();
        for (header, pixels, expected) in [
            (
                "paperx-live/1 384 216 rgba8",
                "bytes((3, 2, 1, 255)) * (384 * 216)",
                true,
            ),
            ("paperx-live/2 384 216 rgba8", "b''", false),
            ("paperx-live/1 216 384 rgba8", "b''", false),
            ("paperx-live/1 384 216 rgb8", "b''", false),
            ("paperx-live/1 384 216 rgba8", "b'1234'", false),
            (
                "paperx-live/1 384 216 rgba8",
                "bytes((3, 2, 1, 1)) * (384 * 216)",
                false,
            ),
        ] {
            fs::write(&bin, format!(r#"{shebang}
import sys
assert sys.argv[1:] == ['--preview-live', '--width', '384', '--height', '216', '--fps', '20', '--hack', 'glmatrix']
header = {header:?}.encode() + b'\n'
sys.stdout.buffer.write(header[:5]); sys.stdout.flush()
sys.stdout.buffer.write(header[5:] + {pixels}); sys.stdout.flush()
"#)).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
            let seen = std::cell::Cell::new(false);
            let result = stream(
                Path::new("unused"),
                &generation,
                || !seen.get(),
                |frame| {
                    assert_eq!(&frame.pixels[..4], &[3, 2, 1, 255]);
                    assert!(frame.meter.is_none());
                    seen.set(true);
                },
            );
            assert_eq!(
                (result.is_ok(), seen.get()),
                (expected, expected),
                "{header} / {pixels}: {result:?}"
            );
        }
    }

    #[test]
    fn native_streams_require_exact_header_and_complete_opaque_frames() {
        let tmp = tempfile::tempdir().unwrap();
        for (engine, name, beat) in [
            (crate::pipes::fixture().engine, "paperpipes", false),
            (crate::drop::fixture().engine, "paperdrop", true),
        ] {
            let bin = tmp.path().join(name);
            let marker = tmp.path().join("pid");
            let python = include_str!("controller/mock_renderer.py")
                .lines()
                .next()
                .unwrap();
            let script = |mode| {
                format!(
                    r#"{python}
import os, pathlib, signal, sys
assert sys.argv[1:8] == ['--preview-live','--width','384','--height','216','--fps','20']
assert ('--test-beat' in sys.argv) == {beat}
assert not any(x in sys.argv for x in ('--audio','--status-fd','--export-still-png'))
pathlib.Path({marker:?}).write_text(str(os.getpid()))
if {mode:?} == 'old': sys.exit(2)
header = b'{name}-live/1 384 216 rgba8\n'
if {mode:?} == 'bad': header = header.replace(b'384', b'383')
os.write(1, header[:6]); os.write(1, header[6:])
if {mode:?} == 'short': os.write(1, b'\xff' * 17); sys.exit(0)
for red in (14, 19):
    sys.stdout.buffer.write(bytes([red, 0, 0, 255]) * (384*216)); sys.stdout.flush()
signal.signal(signal.SIGTERM, signal.SIG_IGN)
signal.pause()
"#,
                    beat = if beat { "True" } else { "False" }
                )
            };
            let doc = if beat {
                Document::Drop(bin.clone(), engine)
            } else {
                Document::Pipes(bin.clone(), engine)
            };
            let (control, _) = Control::channel();
            let generation = control.set(Some((doc, None, Mode::Silent))).unwrap();
            for mode in ["old", "bad", "short", "ok"] {
                fs::write(&bin, script(mode)).unwrap();
                fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
                let count = std::cell::Cell::new(0);
                let result = stream(
                    Path::new("unused"),
                    &generation,
                    || count.get() < 2,
                    |frame| {
                        assert_eq!(frame.pixels.len(), FRAME);
                        assert_eq!(frame.pixels[0], [14, 19][count.get()]);
                        assert!(frame.meter.is_none());
                        count.set(count.get() + 1);
                    },
                );
                assert_eq!(
                    (result.is_ok(), count.get()),
                    if mode == "ok" { (true, 2) } else { (false, 0) }
                );
                let pid = fs::read_to_string(&marker).unwrap();
                assert!(!Path::new("/proc").join(pid).exists());
            }
        }
    }

    #[test]
    fn metered_frames_are_atomic_across_partial_reads_and_draft_edits() {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("helper");
        let python = Command::new("python3")
            .args(["-c", "import sys;print(sys.executable)"])
            .output()
            .unwrap();
        fs::write(&helper, format!("#!{}\n{}", std::str::from_utf8(&python.stdout).unwrap().trim(), r#"
import sys, pathlib, time
assert sys.argv[1:] == ['--preview-live-auto-glsl','--preview-test-beat','016400000046008700640000','--preview-meter','--preview-test-beat-channel0']
assert sys.stdin.buffer.read() == b'edit'
data = pathlib.Path(__file__).with_name('stream').read_bytes()
for n in [3, 15, 20, 2, 4, 5, len(data)]:
    sys.stdout.buffer.write(data[:n])
    sys.stdout.buffer.flush()
    data = data[n:]
    time.sleep(.002)
"#)).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let (control, _wake) = Control::channel();
        let set = |gain| {
            control
                .set(Some((
                    Document::New,
                    Some(b"edit"),
                    Mode::TestBeat {
                        params_hex: format!("01{gain:02x}00000046008700640000"),
                        channel0: true,
                    },
                )))
                .unwrap()
        };
        let first = set(99);
        let now = Instant::now();
        let current = set(100);
        assert!(!Arc::ptr_eq(&first, &current));
        assert!(current.ready_at >= now + PARAM_DEBOUNCE && Arc::ptr_eq(&current, &set(100)));
        let body = dir.path().join("stream");
        let pixels = vec![255; FRAME];
        let m1 = [1, 2, 3, 4, 5, 6, 7, 8];
        let m2 = [8, 7, 6, 5, 4, 3, 2, 1];
        let data = [METER_HEADER, &m1, &pixels, &m2, &pixels].concat();
        fs::write(&body, &data).unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        stream(
            &helper,
            &current,
            || seen.borrow().len() < 2,
            |frame| {
                assert_eq!(frame.pixels, pixels);
                seen.borrow_mut().push(frame.meter.unwrap());
            },
        )
        .unwrap();
        assert_eq!(seen.into_inner(), [m1, m2]);
        let mut bad = data[..METER_HEADER.len() + 8 + FRAME].to_vec();
        *bad.last_mut().unwrap() = 0;
        for invalid in [
            &data[..METER_HEADER.len() + 7],
            &data[..METER_HEADER.len() + 8 + FRAME - 1],
            &bad,
            HEADER,
        ] {
            fs::write(&body, invalid).unwrap();
            assert!(
                stream(
                    &helper,
                    &current,
                    || true,
                    |_| panic!("invalid frame published")
                )
                .is_err()
            );
        }
    }

    #[test]
    #[ignore = "set PAPERTOY_TEST_STILL_HELPER to the packaged libexec/validate-glsl"]
    fn packaged_live_bundle() {
        let helper = PathBuf::from(std::env::var_os("PAPERTOY_TEST_STILL_HELPER").unwrap());
        let bytes = crate::bundle::fixture();
        let (control, _rx) = Control::channel();
        let generation = control
            .set(Some((Document::New, Some(&bytes), Mode::Silent)))
            .unwrap();
        let count = std::cell::Cell::new(0);
        stream(
            &helper,
            &generation,
            || count.get() < 2,
            |frame| {
                assert_eq!(frame.pixels.len(), 384 * 216 * 4);
                assert_eq!(frame.meter, None);
                count.set(count.get() + 1);
            },
        )
        .unwrap();
        assert_eq!(count.get(), 2);
        let beat = control
            .set(Some((
                Document::New,
                Some(&bytes),
                Mode::TestBeat {
                    params_hex: "016400000046008700640000".into(),
                    // Even a stale GLSL preference must not override the manifest.
                    channel0: true,
                },
            )))
            .unwrap();
        let meters = std::cell::RefCell::new(Vec::new());
        stream(
            &helper,
            &beat,
            || meters.borrow().len() < 3,
            |frame| {
                assert_eq!(frame.pixels.len(), FRAME);
                let meter = frame.meter.unwrap();
                assert_eq!(meter[7], 255);
                meters.borrow_mut().push(meter);
            },
        )
        .unwrap();
        assert!(meters.borrow().windows(2).any(|w| w[0] != w[1]));
    }

    #[test]
    fn preview_worker_uses_latest_editor_bytes_instead_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("helper");
        let path = dir.path().join("Original.glsl");
        let mut audio = crate::audio_preferences::Store::load(&dir.path().join("profile"));
        audio
            .save_with_item(
                crate::audio_preferences::Global {
                    audio: papertoy_profile_store::AudioMode::SystemAndMicrophone,
                    ..Default::default()
                },
                &path,
                crate::audio_preferences::Override {
                    audio: Some(papertoy_profile_store::AudioMode::Microphone),
                    ..Default::default()
                },
            )
            .unwrap();
        let good = "void mainImage(out vec4 c, in vec2 p) { c = vec4(1.0); }\n";
        fs::write(&path, "original on disk").unwrap();
        fs::write(dir.path().join("expected"), good).unwrap();
        let pixels = vec![255; FRAME];
        fs::write(
            dir.path().join("frame"),
            [HEADER, pixels.as_slice()].concat(),
        )
        .unwrap();
        // Stand in for the renderer: reject malformed input and only emit a
        // frame if stdin contains the exact valid edit (including its newline).
        let python = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        fs::write(
            &helper,
            format!(
                "#!{}\n{}",
                std::str::from_utf8(&python.stdout).unwrap().trim(),
                "import pathlib, sys
root = pathlib.Path(__file__).parent
assert sys.argv[1:] == ['--preview-live-auto-glsl']
if sys.stdin.buffer.read() != (root / 'expected').read_bytes():
    sys.exit(1)
sys.stdout.buffer.write((root / 'frame').read_bytes())
"
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let (control, _rx) = Control::channel();
        let set = |source: &str| {
            control
                .set(Some((
                    Document::Library(path.clone()),
                    Some(source.as_bytes()),
                    Mode::Silent,
                )))
                .unwrap()
        };
        let broken = set("void mainImage(");
        assert!(stream(&helper, &broken, || true, |_| panic!("unexpected frame")).is_err());

        let arrived = Instant::now();
        let valid = set(good);
        assert!(!Arc::ptr_eq(&broken, &valid));
        assert!(valid.ready_at >= arrived + EDIT_DEBOUNCE);
        assert!(Arc::ptr_eq(&valid, &set(good)));
        let frame = std::cell::RefCell::new(None);
        stream(
            &helper,
            &valid,
            || frame.borrow().is_none(),
            |bytes| *frame.borrow_mut() = Some(bytes.pixels),
        )
        .unwrap();
        assert_eq!(frame.into_inner(), Some(pixels));
        assert_eq!(fs::read_to_string(path).unwrap(), "original on disk");
    }
}

struct Sandbox(Child, bool);

impl Drop for Sandbox {
    fn drop(&mut self) {
        if self.1 && crate::native::wait_for_term(&mut self.0, crate::paperx::TERM_GRACE) {
            return;
        }
        // We have not reaped the group leader. Bubblewrap also kills the
        // sandbox when its parent dies, even across its own session boundary.
        unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn stream(
    helper: &Path,
    generation: &Generation,
    waiting: impl FnMut() -> bool,
    frame_ready: impl FnMut(Frame),
) -> Result<(), String> {
    if let Some((command, header)) = generation
        .document
        .native_command()
        .map_err(|e| e.to_string())?
    {
        return stream_command(
            command,
            header,
            &[],
            matches!(generation.document, Document::PaperX(..)),
            waiting,
            frame_ready,
        );
    }
    let disk_source;
    let source: &[u8] = if let Some(source) = &generation.source {
        source
    } else {
        disk_source = generation.document.read()?;
        &disk_source
    };
    if !crate::bundle::is_bundle(source) && source.len() > crate::validator::MAX_SOURCE {
        return Err("Source exceeds the 1 MiB live preview limit.".into());
    }
    let bundle = crate::bundle::is_bundle(source);
    let mut command = Command::new(helper);
    command
        .arg("--preview-live-auto-glsl")
        .args(bundle.then_some("--bundle"));
    let header = match &generation.mode {
        Mode::Silent => HEADER,
        Mode::TestBeat {
            params_hex,
            channel0,
        } => {
            command.args(["--preview-test-beat", params_hex, "--preview-meter"]);
            if *channel0 && !bundle {
                command.arg("--preview-test-beat-channel0");
            }
            METER_HEADER
        }
    };
    command.env_clear();
    stream_command(command, header, source, false, waiting, frame_ready)
}

fn stream_command(
    mut command: Command,
    header: &[u8],
    source: &[u8],
    graceful_stop: bool,
    mut waiting: impl FnMut() -> bool,
    mut frame_ready: impl FnMut(Frame),
) -> Result<(), String> {
    if !waiting() {
        return Ok(());
    }
    let mut child = Sandbox(
        command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Cannot start live preview: {e}."))?,
        graceful_stop,
    );
    let mut input = child.0.stdin.take();
    let mut output = child.0.stdout.take().unwrap();
    let mut errors = child.0.stderr.take().unwrap();
    let mut log = Vec::new();
    let mut stderr_eof = false;
    let mut source = source;
    let io_error = |e: io::Error| format!("Live preview stopped: {e}.");
    nonblocking(input.as_ref().unwrap()).map_err(io_error)?;
    nonblocking(&output).map_err(io_error)?;
    nonblocking(&errors).map_err(io_error)?;
    let mut banner = vec![0; header.len()];
    let mut header_read = 0;
    let mut meter = [0; 8];
    let meter_len = if header == METER_HEADER { 8 } else { 0 };
    let mut meter_read = 0;
    let mut frame = vec![0; FRAME];
    let mut frame_read = 0;
    let mut deadline = Instant::now() + FRAME_TIMEOUT;
    let retryable = |e: &io::Error| {
        matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        )
    };
    while waiting() {
        if Instant::now() >= deadline {
            return Err("Live preview timed out. Try a still or a simpler shader.".into());
        }
        // Compilation diagnostics can fill the pipe before the first frame.
        // Drain continuously and retain the tail containing pass labels.
        if !stderr_eof {
            let mut buf = [0; 8192];
            match errors.read(&mut buf) {
                Ok(0) => stderr_eof = true,
                Ok(n) => {
                    let discard = (log.len() + n).saturating_sub(20 * 1024);
                    log.drain(..discard);
                    log.extend_from_slice(&buf[..n]);
                }
                Err(e) if retryable(&e) => (),
                Err(e) => return Err(io_error(e)),
            }
        }
        if source.is_empty() {
            input.take();
        } else if let Some(pipe) = &mut input {
            match pipe.write(source) {
                Ok(n) => source = &source[n..],
                Err(e) if retryable(&e) => (),
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    input.take();
                }
                Err(e) => return Err(io_error(e)),
            }
        }
        let (buffer, used) = if header_read < header.len() {
            (banner.as_mut_slice(), &mut header_read)
        } else if meter_read < meter_len {
            (meter.as_mut_slice(), &mut meter_read)
        } else {
            (frame.as_mut_slice(), &mut frame_read)
        };
        match output.read(&mut buffer[*used..]) {
            Ok(0) => {
                if header_read == 0 && !log.is_empty() {
                    return Err(format!(
                        "Could not render a live preview. {}",
                        String::from_utf8_lossy(&log).trim()
                    ));
                }
                return Err(if header_read == 0 {
                    "Could not render a live preview. Use Validate in the editor for GLSL details."
                } else {
                    "Live preview stopped before receiving another frame."
                }
                .into());
            }
            Ok(n) => {
                *used += n;
                if banner[..header_read] != header[..header_read] {
                    return Err("Live preview returned an unexpected format.".into());
                }
                if frame_read == FRAME {
                    if !source.is_empty() || frame.chunks_exact(4).any(|p| p[3] != 255) {
                        return Err("Live preview returned an invalid frame.".into());
                    }
                    frame_ready(Frame {
                        pixels: std::mem::replace(&mut frame, vec![0; FRAME]),
                        meter: (meter_len != 0).then_some(meter),
                    });
                    meter_read = 0;
                    frame_read = 0;
                    // A trickle of partial bytes does not extend the watchdog.
                    deadline = Instant::now() + FRAME_TIMEOUT;
                }
            }
            Err(e) if retryable(&e) => {
                if source.is_empty() {
                    input.take(); // The helper needs EOF before compilation.
                }
                let mut fds = [
                    libc::pollfd {
                        fd: if stderr_eof { -1 } else { errors.as_raw_fd() },
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: output.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: input.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                        events: libc::POLLOUT,
                        revents: 0,
                    },
                ];
                // A frame is larger than the pipe. Wake as soon as the next
                // batch arrives, but still check for cancellation on idle pipes.
                let result =
                    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, CANCEL_POLL_MS) };
                if result < 0 {
                    let error = io::Error::last_os_error();
                    if !retryable(&error) {
                        return Err(io_error(error));
                    }
                }
            }
            Err(e) => return Err(io_error(e)),
        }
    }
    Ok(())
}

pub fn new(
    helper: Option<PathBuf>,
    ui: AppHandle<Settings>,
    stop: Arc<AtomicBool>,
    alive: std::sync::mpsc::Sender<()>,
) -> io::Result<(Control, std::thread::JoinHandle<()>)> {
    let (mut control, rx) = Control::channel();
    control.supports_glsl = helper.is_some();
    let desired = control.desired.clone();
    let worker = std::thread::Builder::new()
        .name("papertoy-live-preview".into())
        .spawn(move || {
            let _alive = alive;
            run(helper.as_deref(), &ui, &stop, &desired, rx)
        })?;
    Ok((control, worker))
}

fn run(
    helper: Option<&Path>,
    ui: &AppHandle<Settings>,
    stop: &AtomicBool,
    desired: &Desired,
    wake: Receiver<()>,
) {
    let slot: Arc<Mutex<Option<Update>>> = Default::default();
    let mut last: Option<Arc<Generation>> = None;
    while !stop.load(Ordering::Acquire) {
        let next = desired.lock().unwrap().clone();
        let Some(next) = next else {
            last = None;
            let _ = wake.recv_timeout(Duration::from_millis(100));
            continue;
        };
        if last.as_ref().is_some_and(|p| Arc::ptr_eq(p, &next)) {
            let _ = wake.recv_timeout(Duration::from_millis(100));
            continue;
        }
        if let Some(delay) = next.ready_at.checked_duration_since(Instant::now())
            && !delay.is_zero()
        {
            // Any edit replaces the pending generation immediately, cancelling
            // the old stream and restarting the quiet period for the new bytes.
            let _ = wake.recv_timeout(delay.min(Duration::from_millis(100)));
            continue;
        }
        last = Some(next.clone());
        let current = || {
            !stop.load(Ordering::Acquire)
                && desired
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &next))
        };
        let publish = |result| {
            if current()
                && slot
                    .lock()
                    .unwrap()
                    .replace((next.clone(), result))
                    .is_none()
            {
                let slot = slot.clone();
                ui.update_if(move |s, _| {
                    let next = slot.lock().unwrap().take();
                    next.is_some_and(|(generation, result)| s.live_frame(generation, result))
                });
            }
        };
        if !current() {
            continue;
        }
        if let Err(error) = stream(
            helper.unwrap_or_else(|| Path::new("")),
            &next,
            current,
            |frame| publish(Ok(frame)),
        ) {
            publish(Err(error));
        }
    }
}
