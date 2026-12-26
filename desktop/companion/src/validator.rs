//! One-shot compiler protocol, independent of wallpaper transactions.
use std::{
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub const MAX_SOURCE: usize = 1024 * 1024;
const MAX_TRANSCRIPT: usize = 20 * 1024;
const TIMEOUT: Duration = Duration::from_secs(4);
// Preview also runs the shader. A software-rendered frame of the bundled
// Pipes shader can take longer than the compile-only validation deadline.
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(8);
pub const PREVIEW_WIDTH: u32 = 384;
pub const PREVIEW_HEIGHT: u32 = 216;
const PREVIEW_HEADER: &[u8] = b"papertoy-preview/1 384 216 rgba8\n";
const PREVIEW_BYTES: usize = PREVIEW_WIDTH as usize * PREVIEW_HEIGHT as usize * 4;

pub enum Request {
    Validate(Arc<str>),
    Import(Arc<[u8]>, Arc<AtomicBool>),
    Project(Arc<crate::common_import::Project>),
    LocalGlsl(crate::glsl_import::Work),
    FileDrop(crate::file_drop::Work),
    Preview(Arc<StillPreview>),
    Format(Arc<str>),
    ExportMashup(crate::drop::MashupExport),
    ExportMilk2(crate::drop::Milk2Export),
    DiscoverAudioApps(Instant),
}

pub struct StillPreview {
    pub document: crate::live_preview::Document,
    source: Option<Arc<[u8]>>,
    ready_at: Instant,
    cancelled: AtomicBool,
}
impl StillPreview {
    pub fn new(document: crate::live_preview::Document, source: Option<&[u8]>) -> Self {
        Self {
            ready_at: Instant::now()
                + if source.is_some() || document.is_native() {
                    crate::live_preview::EDIT_DEBOUNCE
                } else {
                    Duration::ZERO
                },
            document,
            source: source.map(Arc::from),
            cancelled: AtomicBool::new(false),
        }
    }
    pub fn matches(&self, document: &crate::live_preview::Document, source: Option<&[u8]>) -> bool {
        &self.document == document && self.source.as_deref() == source
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

fn check_cancellation(cancelled: Option<&AtomicBool>) -> io::Result<()> {
    if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "job cancelled"));
    }
    Ok(())
}

// Never label a preamble (0), postamble (2), or linker message as an
// editor location. Unknown driver formats remain visible verbatim.
fn editor_line(log: &str) -> Option<usize> {
    let (_, mapped) = log.split_once("\nEditor diagnostic (source 1 = editor line):\n")?;
    mapped.lines().find_map(|line| {
        let line = line
            .strip_prefix("error: fragment compile: ")
            .unwrap_or(line);
        let (n, _) = line.strip_prefix("1:")?.split_once('(')?;
        n.parse::<usize>().ok().filter(|&n| n > 0)
    })
}

pub(crate) fn nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    // SAFETY: fd is borrowed from an owned pipe for both calls.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn verdict(
    status: std::process::ExitStatus,
    full_input: bool,
    raw: &[u8],
    last_discarded: Option<u8>,
) -> Result<String, String> {
    // Parse bytes before lossy display conversion. Zig writes a single LF-terminated
    // backend line (up to 160 renderer bytes); only compile/link failures add a log.
    let reply = raw.iter().position(|&b| b == b'\n').and_then(|end| {
        let backend =
            std::str::from_utf8(raw[..end].strip_prefix(b"papertoy-validate/1: ")?).ok()?;
        (backend.len() <= 160
            && !backend.trim().is_empty()
            && !backend.chars().any(char::is_control))
        .then_some((backend, &raw[end + 1..]))
    });
    let log = String::from_utf8_lossy(raw);
    let truncated = last_discarded.is_some();
    let last_byte = last_discarded.or_else(|| raw.last().copied());
    let suffix = if truncated { "\n[log truncated]" } else { "" };
    match (full_input, status.code(), reply) {
        (true, Some(0), Some((backend, []))) if !truncated => Ok(format!(
            "Valid GLSL on {backend}. Nothing saved or applied."
        )),
        (true, Some(2), Some((_, diagnostic)))
            if last_byte == Some(b'\n')
                && [
                    "",
                    "[Common] ",
                    "[Image] ",
                    "[Buffer A] ",
                    "[Buffer B] ",
                    "[Buffer C] ",
                    "[Buffer D] ",
                ]
                .iter()
                .any(|label| {
                    diagnostic
                        .strip_prefix(label.as_bytes())
                        .is_some_and(|msg| {
                            msg.starts_with(b"error: fragment compile: ")
                                || msg.starts_with(b"error: program link: ")
                        })
                }) =>
        {
            Err(format!(
                "Invalid GLSL.{}\n{}{suffix}",
                editor_line(&log)
                    .map(|n| format!(" Editor line {n}."))
                    .unwrap_or_default(),
                log.trim_end()
            ))
        }
        _ => {
            let reason = if !full_input {
                "compiler input incomplete"
            } else {
                "no compiler verdict"
            };
            Err(format!(
                "Validation unavailable. {reason} ({status}).\n{}{suffix}",
                log.trim_end()
            ))
        }
    }
}

pub(crate) struct Reply {
    pub(crate) status: std::process::ExitStatus,
    pub(crate) full_input: bool,
    pub(crate) diagnostics: Vec<u8>,
    last_discarded: Option<u8>,
    pub(crate) stdout: Vec<u8>,
}

fn exchange(
    child: &mut Child,
    mut source: &[u8],
    deadline: Instant,
    output_limit: usize,
    cancelled: Option<&AtomicBool>,
) -> io::Result<Reply> {
    let mut input = child.stdin.take();
    let mut output = child.stderr.take().unwrap();
    nonblocking(input.as_ref().unwrap())?;
    nonblocking(&output)?;
    let mut frame_pipe = child.stdout.take();
    if let Some(pipe) = &frame_pipe {
        nonblocking(pipe)?;
    }
    let mut stdout = Vec::new();
    let mut raw = Vec::new();
    let mut last_discarded = None;
    let mut eof = false;
    let mut buf = [0; 8192];
    loop {
        check_cancellation(cancelled)?;
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "compiler timed out",
            ));
        }
        let mut progress = false;
        if source.is_empty() {
            input.take(); // EOF is the end of the document.
        } else if let Some(pipe) = &mut input {
            match pipe.write(source) {
                Ok(n) => {
                    source = &source[n..];
                    progress = n != 0;
                }
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    input.take();
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::Interrupted =>
                {
                    ()
                }
                Err(e) => return Err(e),
            }
        }
        if !eof {
            match output.read(&mut buf) {
                Ok(0) => eof = true,
                Ok(n) => {
                    let keep = n.min(MAX_TRANSCRIPT - raw.len());
                    raw.extend_from_slice(&buf[..keep]);
                    if n != keep {
                        last_discarded = Some(buf[n - 1]);
                    }
                    progress = true; // Drain even after reaching the retention bound.
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::Interrupted =>
                {
                    ()
                }
                Err(e) => return Err(e),
            }
        }
        if let Some(pipe) = &mut frame_pipe {
            match pipe.read(&mut buf) {
                Ok(0) => {
                    frame_pipe.take();
                }
                Ok(n) => {
                    if stdout.len() + n > output_limit {
                        return Err(io::Error::other("helper output exceeds the limit"));
                    }
                    stdout.extend_from_slice(&buf[..n]);
                    progress = true;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    ()
                }
                Err(e) => return Err(e),
            }
        }
        // Do not reap until stderr reaches EOF; a stalled inherited pipe still
        // belongs to the process group and is subject to the same deadline.
        if eof
            && frame_pipe.is_none()
            && let Some(status) = child.try_wait()?
        {
            return Ok(Reply {
                status,
                full_input: source.is_empty(),
                diagnostics: raw,
                last_discarded,
                stdout,
            });
        }
        if !progress {
            // Large asset uploads and 4K exports must not pay a fixed sleep
            // for every pipe window. Keep the cancellation check bounded.
            let mut fds = [
                libc::pollfd {
                    fd: input.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                    events: libc::POLLOUT,
                    revents: 0,
                },
                libc::pollfd {
                    fd: if eof { -1 } else { output.as_raw_fd() },
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: frame_pipe.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: the pipe owners stay alive throughout poll.
            if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 4) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
}

fn run(
    helper: &Path,
    source: &str,
    timeout: Duration,
    mode: &str,
    output_limit: usize,
) -> io::Result<Reply> {
    run_job(
        helper,
        &[mode],
        source.as_bytes(),
        Instant::now() + timeout,
        output_limit,
        None,
    )
}

pub(crate) fn run_job(
    helper: &Path,
    args: &[&str],
    source: &[u8],
    deadline: Instant,
    output_limit: usize,
    cancelled: Option<&AtomicBool>,
) -> io::Result<Reply> {
    // The packaged helper supplies a private namespace and pinned Mesa. These
    // environment settings alone are NOT a sandbox for an unpackaged renderer.
    let mut cmd = Command::new(helper);
    cmd.args(args)
        .args(crate::bundle::is_bundle(source).then_some("--bundle"))
        .env_clear()
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env("GALLIUM_DRIVER", "llvmpipe")
        .env("MESA_SHADER_CACHE_DISABLE", "true")
        .env("LP_NUM_THREADS", "1");
    bounded(cmd, source, deadline, output_limit, cancelled)
}

pub(crate) fn bounded(
    cmd: Command,
    source: &[u8],
    deadline: Instant,
    output_limit: usize,
    cancelled: Option<&AtomicBool>,
) -> io::Result<Reply> {
    bounded_with_stop(cmd, source, deadline, output_limit, cancelled, false)
}

fn bounded_with_stop(
    mut cmd: Command,
    source: &[u8],
    deadline: Instant,
    output_limit: usize,
    cancelled: Option<&AtomicBool>,
    graceful_stop: bool,
) -> io::Result<Reply> {
    check_cancellation(cancelled)?;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(if output_limit != 0 {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let result = exchange(&mut child, source, deadline, output_limit, cancelled);
    if result.is_err()
        && !(graceful_stop && crate::native::wait_for_term(&mut child, crate::paperx::TERM_GRACE))
    {
        // Own group, not the wallpaper process. The leader has not been reaped.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.kill();
        child.wait()?;
    }
    result
}

pub fn validate(helper: &Path, source: &str) -> String {
    validate_inner(helper, source.as_bytes(), None).unwrap_or_else(|message| message)
}

pub fn validate_import(helper: &Path, source: &[u8], cancelled: &AtomicBool) -> Result<(), String> {
    validate_inner(helper, source, Some(cancelled)).map(|_| ())
}

fn validate_inner(
    helper: &Path,
    source: &[u8],
    cancelled: Option<&AtomicBool>,
) -> Result<String, String> {
    if crate::bundle::is_bundle(source) {
        crate::bundle::decode(source).map_err(|e| e.to_string())?;
    } else if source.len() > MAX_SOURCE {
        return Err("Source exceeds the 1 MiB validation limit.".into());
    }
    run_job(
        helper,
        &["--validate-glsl"],
        source,
        Instant::now() + TIMEOUT,
        0,
        cancelled,
    )
    .map_err(|e| format!("Validation unavailable: {e}."))
    .and_then(|r| verdict(r.status, r.full_input, &r.diagnostics, r.last_discarded))
}

pub fn format(helper: &Path, source: &str) -> Result<String, String> {
    if source.len() > MAX_SOURCE {
        return Err("Source exceeds the 1 MiB formatting limit.".into());
    }
    let source = normalize_for_format(source);
    let reply = run(helper, &source, TIMEOUT, "--format-glsl", MAX_SOURCE)
        .map_err(|e| format!("Formatting unavailable: {e}."))?;
    if !reply.full_input || !reply.status.success() {
        let log = String::from_utf8_lossy(&reply.diagnostics);
        let first = log.lines().next().unwrap_or_default();
        let first = first.strip_prefix("/proc/self/fd/0:").unwrap_or(first);
        return Err(format!("Could not format GLSL. {first}").trim_end().into());
    }
    String::from_utf8(reply.stdout).map_err(|_| "Formatter returned invalid text.".into())
}

fn normalize_for_format(source: &str) -> String {
    source
        .chars()
        .filter_map(|c| match c {
            '\u{feff}' | '\u{200b}' | '\u{200c}' | '\u{200d}' => None,
            '\u{a0}' => Some(' '),
            _ => Some(c),
        })
        .collect()
}

fn preview_diagnostic(raw: &[u8]) -> Option<String> {
    let log = String::from_utf8_lossy(raw);
    let mut lines = log.lines().map(str::trim);
    let line = lines
        .clone()
        .find(|l| l.starts_with("Note: No mainImage"))
        .or_else(|| {
            lines.find(|l| {
                let message = if l.starts_with('[') {
                    l.split_once("] ").map_or(*l, |(_, message)| message)
                } else {
                    l
                };
                message.starts_with("error: fragment compile:")
                    || message.starts_with("error: program link:")
            })
        });
    // PT1 still previews can fail in the renderer's normal draw path, which
    // prefixes the useful driver lines with a multi-line generic explanation.
    let render_diagnostic = || {
        for (heading, prefix) in [
            ("\nShader log:\n", "error: fragment compile:"),
            ("\nProgram log:\n", "error: program link:"),
        ] {
            if let Some((_, body)) = log.split_once(heading) {
                let mut entries = body.lines().map(str::trim).filter(|l| !l.is_empty());
                if let Some(detail) = entries
                    .clone()
                    .find(|l| l.contains("error:") || l.starts_with("ERROR:"))
                    .or_else(|| entries.next())
                {
                    return Some(format!("{prefix} {detail}"));
                }
            }
        }
        None
    };
    let rendered = line.is_none().then(render_diagnostic).flatten();
    let line = line.or(rendered.as_deref()).or_else(|| {
        log.lines()
            .map(str::trim)
            .find(|l| l.starts_with("Preview unavailable:") || *l == "Invalid bundle.")
    })?;
    let mut chars = line.chars().filter(|c| !c.is_control());
    let mut concise: String = chars.by_ref().take(400).collect();
    if chars.next().is_some() {
        concise.push('…');
    }
    Some(concise)
}

fn preview_error(e: io::Error) -> String {
    if e.kind() == io::ErrorKind::TimedOut {
        "Preview timed out (heavy shader — still valid to apply).".into()
    } else {
        format!("Preview unavailable: {e}.")
    }
}

fn preview_frame(r: Reply) -> Result<Vec<u8>, String> {
    if !r.status.success() {
        if let Some(message) = preview_diagnostic(&r.diagnostics) {
            return Err(message);
        }
        if r.status.code() == Some(2) {
            return Err("Preview could not compile this shader. Use Validate for details.".into());
        }
    }
    if r.full_input
        && r.status.success()
        && let Some(pixels) = r.stdout.strip_prefix(PREVIEW_HEADER)
        && pixels.len() == PREVIEW_BYTES
        && pixels.chunks_exact(4).all(|p| p[3] == 255)
    {
        return Ok(pixels.to_vec());
    }
    Err("Preview unavailable: the renderer did not return a complete frame.".into())
}

pub fn preview_pipes(request: &StillPreview) -> Result<Vec<u8>, String> {
    let crate::live_preview::Document::Pipes(bin, engine) = &request.document else {
        return Err("Expected a 3D Pipes preview.".into());
    };
    let run = || -> io::Result<Vec<u8>> {
        let cancelled = Some(&request.cancelled);
        wait_for_preview(request)?;
        let mut cmd = Command::new(bin);
        cmd.args(crate::pipes::style(engine)?).args([
            "--freeze-at",
            "120",
            "--export-still-png",
            "384",
            "216",
        ]);
        crate::native::headless(&mut cmd);
        let reply = bounded(
            cmd,
            &[],
            Instant::now() + PREVIEW_TIMEOUT,
            PREVIEW_BYTES * 2,
            cancelled,
        )?;
        if !reply.status.success() {
            return Err(io::Error::other(format!(
                "paperpipes export exited with {}",
                reply.status
            )));
        }
        native_png(reply.stdout, "3D Pipes")
    };
    run().map_err(|e| format!("3D Pipes preview unavailable: {e}."))
}

pub fn preview_drop(request: &StillPreview) -> Result<Vec<u8>, String> {
    let crate::live_preview::Document::Drop(bin, engine) = &request.document else {
        return Err("Expected a MilkDrop preview.".into());
    };
    let run = || -> io::Result<Vec<u8>> {
        wait_for_preview(request)?;
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("still.png");
        let mut cmd = Command::new(bin);
        cmd.args(crate::drop::style_at(bin, engine)?)
            .arg("--export-still-png")
            .arg(&output)
            .args([
                "--width",
                "384",
                "--height",
                "216",
                "--frames",
                "20",
                "--test-beat",
            ]);
        crate::native::headless(&mut cmd);
        let reply = bounded(
            cmd,
            &[],
            Instant::now() + PREVIEW_TIMEOUT,
            MAX_TRANSCRIPT,
            Some(&request.cancelled),
        )?;
        if !reply.status.success() {
            return Err(io::Error::other(format!(
                "paperdrop export exited with {}",
                reply.status
            )));
        }
        read_native_png(&output, "MilkDrop")
    };
    run().map_err(|e| format!("MilkDrop preview unavailable: {e}."))
}

pub fn validate_drop_import(
    bin: &Path,
    path: &Path,
    milk2: bool,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let run = || -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let png = dir.path().join("validation.png");
        let mut cmd = Command::new(bin);
        cmd.arg(if milk2 { "--milk2" } else { "--preset" })
            .arg(path)
            .arg("--export-still-png")
            .arg(&png)
            .args(["--width", "96", "--height", "64", "--frames", "2"]);
        crate::native::headless(&mut cmd);
        let reply = bounded(
            cmd,
            &[],
            Instant::now() + PREVIEW_TIMEOUT,
            MAX_TRANSCRIPT,
            Some(cancelled),
        )?;
        if !reply.status.success() || !png.exists() {
            return Err(io::Error::other(format!(
                "PaperDrop rejected the preset ({})",
                reply.status
            )));
        }
        Ok(())
    };
    run().map_err(|e| format!("Dropped preset could not be validated: {e}."))
}

pub fn preview_paperx(request: &StillPreview) -> Result<Vec<u8>, String> {
    let crate::live_preview::Document::PaperX(bin, engine, test_beat) = &request.document else {
        return Err("Expected an XScreenSaver preview.".into());
    };
    let run = || -> io::Result<Vec<u8>> {
        wait_for_preview(request)?;
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("still.png");
        let mut cmd = Command::new(bin);
        crate::native::headless(&mut cmd);
        cmd.arg("--export-still-png")
            .arg(&output)
            .args(crate::paperx::style(engine)?)
            .args(test_beat.then_some("--test-beat"))
            .args(["--width", "384", "--height", "216"]);
        let reply = bounded_with_stop(
            cmd,
            &[],
            Instant::now() + PREVIEW_TIMEOUT,
            0,
            Some(&request.cancelled),
            true,
        )?;
        if !reply.status.success() {
            return Err(io::Error::other(format!(
                "paperx export exited with {}: {}",
                reply.status,
                String::from_utf8_lossy(&reply.diagnostics).trim()
            )));
        }
        read_native_png(&output, "XScreenSaver")
    };
    run().map_err(|e| format!("XScreenSaver preview unavailable: {e}."))
}

fn read_native_png(output: &Path, title: &str) -> io::Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(output)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular PNG file"));
    }
    let mut bytes = Vec::new();
    file.take((PREVIEW_BYTES * 2 + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > PREVIEW_BYTES * 2 {
        return Err(io::Error::other("PNG exceeds the preview size limit"));
    }
    native_png(bytes, title)
}

fn native_png(bytes: Vec<u8>, name: &str) -> io::Result<Vec<u8>> {
    let mut reader = png::Decoder::new(io::Cursor::new(bytes))
        .read_info()
        .map_err(io::Error::other)?;
    if reader.info().size() != (PREVIEW_WIDTH, PREVIEW_HEIGHT)
        || reader.output_color_type() != (png::ColorType::Rgba, png::BitDepth::Eight)
        || reader.info().animation_control.is_some()
    {
        return Err(io::Error::other(format!("Unexpected {name} PNG format")));
    }
    let mut pixels = vec![0; PREVIEW_BYTES];
    reader.next_frame(&mut pixels).map_err(io::Error::other)?;
    reader.finish().map_err(io::Error::other)?;
    Ok(pixels)
}

fn wait_for_preview(request: &StillPreview) -> io::Result<()> {
    let cancelled = Some(&request.cancelled);
    while let Some(delay) = request.ready_at.checked_duration_since(Instant::now()) {
        check_cancellation(cancelled)?;
        thread::sleep(delay.min(Duration::from_millis(20)));
    }
    check_cancellation(cancelled)
}

pub fn preview(helper: &Path, request: &StillPreview) -> Result<Vec<u8>, String> {
    let cancelled = Some(&request.cancelled);
    wait_for_preview(request).map_err(|e| e.to_string())?;
    let disk_source;
    let source = if let Some(source) = request.source.as_deref() {
        source
    } else {
        disk_source = request.document.read()?;
        &disk_source
    };
    if !crate::bundle::is_bundle(source) && source.len() > MAX_SOURCE {
        return Err("Preview source exceeds 1 MiB.".into());
    }
    preview_frame(
        run_job(
            helper,
            &["--preview-glsl"],
            source,
            Instant::now() + PREVIEW_TIMEOUT,
            PREVIEW_HEADER.len() + PREVIEW_BYTES,
            cancelled,
        )
        .map_err(preview_error)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn pipes_preview_is_bounded_export_only_and_requires_complete_png() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = crate::pipes::mock_binary(root);
        let request = || {
            StillPreview::new(
                crate::live_preview::Document::Pipes(bin.clone(), crate::pipes::fixture().engine),
                None,
            )
        };
        let data = vec![42; PREVIEW_BYTES];
        let mut bytes = Vec::new();
        {
            let mut png = png::Encoder::new(&mut bytes, PREVIEW_WIDTH, PREVIEW_HEIGHT);
            png.set_color(png::ColorType::Rgba);
            png.write_header().unwrap().write_image_data(&data).unwrap();
        }
        let cancelled = request();
        cancelled.cancel();
        assert!(preview_pipes(&cancelled).is_err());
        assert!(!root.join("preview-args").exists());
        fs::write(root.join("preview.png"), &bytes).unwrap();
        assert_eq!(preview_pipes(&request()).unwrap(), data);
        assert_eq!(
            fs::read_to_string(root.join("preview-args")).unwrap(),
            "--theme jade --joints mixed --seed 18446744073709551615 --freeze-at 120 --export-still-png 384 216"
        );
        assert!(!root.join("native").exists());
        fs::write(root.join("preview.png"), &bytes[..bytes.len() - 7]).unwrap();
        assert!(preview_pipes(&request()).is_err());
        fs::write(root.join("preview.png"), vec![0; PREVIEW_BYTES * 2 + 1]).unwrap();
        assert!(
            preview_pipes(&request())
                .unwrap_err()
                .contains("exceeds the limit")
        );
    }

    #[test]
    fn drop_preview_is_file_only_silent_and_removes_successful_or_invalid_export() {
        use papertoy_profile_store::{AudioMode, Engine};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = crate::drop::mock_binary(root);
        let mut engine = crate::drop::fixture().engine;
        let Engine::Drop { settings } = &mut engine else {
            unreachable!()
        };
        settings.audio = AudioMode::Microphone;
        let request = || {
            StillPreview::new(
                crate::live_preview::Document::Drop(bin.clone(), engine.clone()),
                None,
            )
        };
        let data = vec![42; PREVIEW_BYTES];
        let mut bytes = Vec::new();
        {
            let mut png = png::Encoder::new(&mut bytes, PREVIEW_WIDTH, PREVIEW_HEIGHT);
            png.set_color(png::ColorType::Rgba);
            png.write_header().unwrap().write_image_data(&data).unwrap();
        }
        let cancelled = request();
        cancelled.cancel();
        assert!(preview_drop(&cancelled).is_err());
        assert!(!root.join("still-path").exists());
        for size in [bytes.len(), bytes.len() - 7] {
            fs::write(root.join("preview.png"), &bytes[..size]).unwrap();
            let result = preview_drop(&request());
            if size == bytes.len() {
                assert_eq!(result.unwrap(), data);
            } else {
                assert!(result.is_err());
            }
            let output =
                std::path::PathBuf::from(fs::read_to_string(root.join("still-path")).unwrap());
            assert!(!output.parent().unwrap().exists());
            assert!(!root.join("drop-pid").exists());
        }
    }

    #[test]
    fn cancelled_still_preview_never_runs_if_queued_and_reaps_running_helper() {
        let tmp = tempfile::tempdir().unwrap();
        let helper = tmp.path().join("helper");
        let shader = tmp.path().join("source.glsl");
        let pid_file = tmp.path().join("pid");
        fs::write(&shader, "// fake source").unwrap();
        let python = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        fs::write(
            &helper,
            format!(
                "#!{}\nimport os, pathlib, time\npathlib.Path(__file__).with_name('pid').write_text(str(os.getpid()))\ntime.sleep(60)\n",
                std::str::from_utf8(&python.stdout).unwrap().trim()
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let cancelled =
            StillPreview::new(crate::live_preview::Document::Library(shader.clone()), None);
        cancelled.cancel();
        assert!(
            preview(&helper, &cancelled)
                .unwrap_err()
                .contains("cancelled")
        );
        assert!(!pid_file.exists());

        let live = StillPreview::new(crate::live_preview::Document::Library(shader), None);
        thread::scope(|scope| {
            let job = scope.spawn(|| preview(&helper, &live));
            let deadline = Instant::now() + Duration::from_secs(5);
            let pid = loop {
                if let Ok(pid) = fs::read_to_string(&pid_file)
                    && !pid.is_empty()
                {
                    break pid;
                }
                assert!(Instant::now() < deadline, "preview helper did not start");
                thread::sleep(Duration::from_millis(10));
            };
            let process = Path::new("/proc").join(pid);
            assert!(process.exists());
            live.cancel();
            assert!(job.join().unwrap().unwrap_err().contains("cancelled"));
            assert!(!process.exists());
        });
    }

    #[test]
    fn preview_accepts_only_complete_opaque_frames_from_a_successful_helper() {
        let mut frame = PREVIEW_HEADER.to_vec();
        frame.extend_from_slice(&[0, 0, 0, 255].repeat(PREVIEW_BYTES / 4));
        let reply = |frame: Vec<u8>, full_input, code| Reply {
            status: std::process::ExitStatus::from_raw(code << 8),
            full_input,
            diagnostics: Vec::new(),
            last_discarded: None,
            stdout: frame,
        };
        assert_eq!(
            preview_frame(reply(frame.clone(), true, 0)).unwrap().len(),
            PREVIEW_BYTES
        );
        assert!(preview_frame(reply(frame.clone(), false, 0)).is_err());
        assert!(preview_frame(reply(frame.clone(), true, 3)).is_err());
        let mut extra = frame.clone();
        extra.push(0);
        assert!(preview_frame(reply(extra, true, 0)).is_err());
        frame.pop();
        assert!(preview_frame(reply(frame, true, 0)).is_err());
    }

    #[test]
    fn rejects_incomplete_or_mismatched_replies() {
        let header = &b"papertoy-validate/1: fixture\n"[..];
        let invalid = [header, b"error: fragment compile: syntax error\n"].concat();
        let status = |code| std::process::ExitStatus::from_raw(code << 8);
        assert!(
            verdict(status(0), true, header, None)
                .unwrap()
                .starts_with("Valid GLSL on fixture.")
        );
        assert!(
            verdict(status(2), true, &invalid, None)
                .unwrap_err()
                .starts_with("Invalid GLSL.")
        );
        for bad_header in [
            &b""[..],
            b"notice\npapertoy-validate/1: fixture\n",
            b"papertoy-validate/1: \n",
            b"papertoy-validate/1:    \n",
            b"papertoy-validate/1: fixture",
            b"papertoy-validate/1: x\0y\n",
            b"papertoy-validate/1: \xff\n",
            b"papertoy-validate/2: fixture\n",
        ] {
            for code in [0, 2] {
                let reply = if code == 2 {
                    [bad_header, b"error: program link: failure\n"].concat()
                } else {
                    bad_header.to_vec()
                };
                assert!(
                    verdict(status(code), true, &reply, None)
                        .unwrap_err()
                        .starts_with("Validation unavailable.")
                );
            }
        }
        for (code, reply) in [
            (0, invalid.as_slice()),
            (2, header),
            (3, header),
            (4, header),
            (1, header),
        ] {
            assert!(
                verdict(status(code), true, reply, None)
                    .unwrap_err()
                    .starts_with("Validation unavailable.")
            );
        }
        let missing_end = [header, b"error: program link: unfinished"].concat();
        assert!(
            verdict(status(2), true, &missing_end, None)
                .unwrap_err()
                .starts_with("Validation unavailable.")
        );
        let mut retained = invalid;
        retained.resize(MAX_TRANSCRIPT, b'x');
        let incomplete = verdict(status(2), true, &retained, Some(b'x')).unwrap_err();
        assert!(incomplete.starts_with("Validation unavailable."));
        assert!(incomplete.ends_with("[log truncated]") && incomplete.len() < MAX_TRANSCRIPT + 100);
    }

    #[test]
    fn closed_stdin_cannot_validate_or_invalidate_a_partial_document() {
        let source = vec![b'a'; MAX_SOURCE];
        for code in [0, 2] {
            let mut child = Command::new("python3").args(["-c",
                "import os,sys; os.close(0); rc=int(sys.argv[1]); os.write(2,b'papertoy-validate/1: fixture\\n'+(b'error: program link: synthetic\\n' if rc==2 else b'')); sys.exit(rc)",
                &code.to_string()]).stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            // Ensure the entire source cannot fit in the unread pipe.
            let fd = child.stdin.as_ref().unwrap().as_raw_fd();
            assert!(matches!(
                unsafe { libc::fcntl(fd, libc::F_SETPIPE_SZ, 4096) },
                1..=65536
            ));
            let r = exchange(&mut child, &source, Instant::now() + TIMEOUT, 0, None).unwrap();
            let result =
                verdict(r.status, r.full_input, &r.diagnostics, r.last_discarded).unwrap_err();
            assert!(
                result.starts_with("Validation unavailable. compiler input incomplete"),
                "{result}"
            );
            assert!(result.contains("papertoy-validate/1: fixture"));
        }
    }

    #[test]
    fn drains_noisy_helper_while_feeding_full_document() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let helper = tmp.path().join("noisy");
        let python = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        fs::write(&helper, format!("#!{}\nimport os,sys\nassert sys.argv[1:] == ['--validate-glsl']\nos.write(1,b'o'*262144)\nos.write(2,b'papertoy-validate/1: test fixture\\nerror: fragment compile: '+b'e'*262144+b'\\n')\nsys.exit(2 if sys.stdin.buffer.read()==b'a'*1048576 else 3)\n", String::from_utf8(python.stdout).unwrap().trim())).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let result = validate(&helper, &"a".repeat(MAX_SOURCE));
        assert!(result.starts_with("Invalid GLSL."));
        assert!(result.ends_with("[log truncated]"));
        assert!(result.len() < MAX_TRANSCRIPT + 100);
    }
    #[test]
    fn map_only_editor_source_in_numbered_pass() {
        let marker = "\nEditor diagnostic (source 1 = editor line):\n";
        assert_eq!(editor_line("error: fragment compile: 1:9(2): bad"), None);
        assert_eq!(
            editor_line(&format!("{marker}error: fragment compile: 2:4(3): nope")),
            None
        );
        assert_eq!(
            editor_line(&format!("{marker}error: fragment compile: 1:4(3): bad")),
            Some(4)
        );
    }
    #[test]
    fn limit_before_launch() {
        assert!(validate(Path::new("/nonexistent"), &"a".repeat(MAX_SOURCE + 1)).contains("1 MiB"));
    }
    #[test]
    fn missing_compiler_is_not_invalid_glsl() {
        assert!(
            validate(Path::new("/nonexistent"), "shader").starts_with("Validation unavailable")
        );
    }
    #[test]
    fn formatting_normalizes_invisible_characters_without_changing_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let helper = tmp.path().join("format");
        let python = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        fs::write(&helper, format!("#!{}\nimport sys\nassert sys.argv[1:] == ['--format-glsl']\nsys.stdout.buffer.write(sys.stdin.buffer.read())\n", String::from_utf8_lossy(&python.stdout).trim())).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            format(
                &helper,
                "\u{feff}void\u{a0}mainImage\u{200b}(\u{200c})\r\n\u{200d}\n// café"
            )
            .unwrap(),
            "void mainImage()\r\n\n// café"
        );
    }

    #[test]
    fn still_preview_errors_show_only_actionable_diagnostics() {
        let failed = |log: &str| Reply {
            status: std::process::ExitStatus::from_raw(2 << 8),
            full_input: true,
            stdout: Vec::new(),
            diagnostics: log.as_bytes().to_vec(),
            last_discarded: None,
        };
        for diagnostic in [
            "error: fragment compile: 0:12(1): syntax error",
            "[Image] error: program link: unresolved symbol",
        ] {
            let log = format!("papertoy-preview/1: llvmpipe\n{diagnostic}\nfollow-up\n");
            assert_eq!(preview_frame(failed(&log)).unwrap_err(), diagnostic);
        }
        assert_eq!(
            preview_frame(failed("papertoy-preview/1: llvmpipe\nerror: failed to compile shader!\nThis might mean the shader is broken\n\nShader log:\n0:11(2): warning: unused variable\n0:12(1): error: syntax error\n")).unwrap_err(),
            "error: fragment compile: 0:12(1): error: syntax error",
        );
        let note = "Note: No mainImage(out vec4, in vec2) entry point found (this looks like a Common/helper shader file).";
        let log = format!(
            "papertoy-preview/1: llvmpipe\nerror: fragment compile: no matching function\n{note}\n"
        );
        assert_eq!(preview_frame(failed(&log)).unwrap_err(), note);
        assert_eq!(
            preview_error(io::ErrorKind::TimedOut.into()),
            "Preview timed out (heavy shader — still valid to apply)."
        );
    }
}
