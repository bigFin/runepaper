// SPDX-License-Identifier: GPL-3.0-only
//! Explicit offline export. This worker neither owns nor commands wallpaper playback.
use crate::{bundle, controller, native, settings::Settings, watermark::Watermark, wire};
use papertoy_profile_store::{AudioControls, AudioRecipe};
use rune::{El, LiveRegion, TextEdit, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, Kit, SegmentedControl, TextInput};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const PRESETS: [(&str, &str); 4] = [
    ("1080p (1920×1080)", "1920x1080"),
    ("Vertical (1080×1920)", "1080x1920"),
    ("1440p (2560×1440)", "2560x1440"),
    ("Ultrawide (3440×1440)", "3440x1440"),
];
const RATES: [u8; 2] = [30, 60];

enum Sound {
    Silent(u16),
    Wav(PathBuf, AudioRecipe, AudioControls),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Choice {
    #[default]
    Glsl,
    Pipes,
    Drop,
}

impl Choice {
    fn label(self) -> &'static str {
        match self {
            Self::Glsl => "GLSL Shader",
            Self::Pipes => "3D Pipes",
            Self::Drop => "MilkDrop",
        }
    }
    fn stem(self) -> &'static Path {
        Path::new(match self {
            Self::Glsl => "shader",
            Self::Pipes => "3d-pipes",
            Self::Drop => "milkdrop",
        })
    }
    fn choices(s: &Settings) -> Vec<Self> {
        let mut available = vec![Self::Glsl];
        if s.pipes_renderer.is_some() {
            available.push(Self::Pipes);
        }
        if s.drop_renderer.is_some() {
            available.push(Self::Drop);
        }
        available
    }
}

enum Source {
    Glsl(PathBuf),
    Native {
        choice: Choice,
        bin: PathBuf,
        style: Vec<String>,
    },
}

impl Source {
    fn staged_shader(&self) -> io::Result<Option<tempfile::NamedTempFile>> {
        let Self::Glsl(path) = self else {
            return Ok(None);
        };
        let bytes =
            wire::read_library_source(path).map_err(|e| stage("Cannot read Local shader", e))?;
        let mut shader = tempfile::Builder::new()
            .prefix("runepaper-video-shader-")
            .tempfile()?;
        shader.write_all(&bytes)?;
        Ok(Some(shader))
    }
}

pub(super) struct Request {
    source: Source,
    size: &'static str,
    fps: u8,
    sound: Sound,
    brightness: u8,
    watermark: bool,
    dest: PathBuf,
    default_dest: bool,
    pub cancelled: Arc<AtomicBool>,
}

pub struct Studio {
    choice: Choice,
    wav: TextEdit,
    duration: TextEdit,
    output: TextEdit,
    preset: usize,
    rate: usize,
    watermark: bool,
    expanded: bool,
    checked: bool,
    sender: Option<SyncSender<Request>>,
    pending: Option<Arc<AtomicBool>>,
    status: String,
}

impl Default for Studio {
    fn default() -> Self {
        Self {
            choice: Choice::Glsl,
            wav: TextEdit::default(),
            duration: TextEdit::new("10"),
            output: TextEdit::default(),
            preset: 0,
            rate: 0,
            watermark: false,
            expanded: false,
            checked: false,
            sender: None,
            pending: None,
            status: String::new(),
        }
    }
}

impl Studio {
    pub fn discovered(&mut self, sender: Option<SyncSender<Request>>) {
        self.checked = true;
        self.sender = sender;
    }

    fn cancel(&mut self) {
        if let Some(token) = &self.pending {
            token.store(true, Ordering::Release);
            self.status = "Cancelling…".into();
        }
    }

    pub fn shutdown(&mut self) -> bool {
        self.cancel();
        self.sender.take();
        self.pending.is_some()
    }

    pub fn finish(&mut self, token: &Arc<AtomicBool>, result: io::Result<PathBuf>) {
        if !self.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, token)) {
            return;
        }
        self.pending = None;
        self.status = match result {
            Ok(path) => format!("Saved {}", path.display()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => "Export cancelled.".into(),
            Err(error) => format!("Could not export MP4: {error}"),
        };
    }
}

fn default_path(profile: &Path, shader: &Path, size: &str) -> PathBuf {
    let mut name = shader.file_stem().unwrap_or_default().to_os_string();
    // Leave room for the suffix even for the longest valid Local filenames.
    if name.len() > 230 {
        name = "shader".into();
    }
    name.push(format!("-{size}.mp4"));
    profile.join("exports").join(name)
}

fn extension(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
}

fn check_path_text(text: &str, kind: &str) -> io::Result<()> {
    if text.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{kind} path must not contain control characters."),
        ));
    }
    Ok(())
}

fn request(s: &Settings) -> Result<Request, String> {
    let studio = &s.video_export;
    check_path_text(&studio.wav.text, "WAV").map_err(|e| e.to_string())?;
    check_path_text(&studio.output.text, "MP4 output").map_err(|e| e.to_string())?;
    if studio.choice == Choice::Glsl && s.editor.open && s.editor.dirty() {
        return Err("Save or discard your Local edits before exporting.".into());
    }
    let source = match studio.choice {
        Choice::Glsl => Source::Glsl(
            s.available()
                .cloned()
                .ok_or("Choose a Local shader first.")?,
        ),
        Choice::Pipes => Source::Native {
            choice: Choice::Pipes,
            bin: s.pipes_renderer.clone().ok_or(crate::pipes::MISSING)?,
            style: crate::pipes::style(&s.pipes.engine()?).map_err(|e| e.to_string())?,
        },
        Choice::Drop => Source::Native {
            choice: Choice::Drop,
            bin: s.drop_renderer.clone().ok_or(crate::drop::MISSING)?,
            style: crate::drop::style(&s.drop_draft.engine(true)?).map_err(|e| e.to_string())?,
        },
    };
    let size = PRESETS[studio.preset].1;
    let wav = studio.wav.text.trim();
    let (sound, brightness) = if wav.is_empty() {
        let duration = studio
            .duration
            .text
            .trim()
            .parse()
            .ok()
            .filter(|value| (1..=600).contains(value))
            .ok_or("Enter a whole duration from 1 to 600 seconds.")?;
        let brightness = if studio.choice == Choice::Glsl {
            s.brightness.percent()?
        } else {
            100
        };
        (Sound::Silent(duration), brightness)
    } else {
        let (recipe, controls, brightness) = if let Source::Glsl(shader) = &source {
            let (_, recipe, controls, brightness) = s.preview_draft(Some(shader))?;
            (recipe, controls, brightness)
        } else {
            (Default::default(), Default::default(), 100)
        };
        (Sound::Wav(wav.into(), recipe, controls), brightness)
    };
    let output = studio.output.text.trim();
    let default_dest = output.is_empty();
    let dest = if default_dest {
        let name = match &source {
            Source::Glsl(shader) => shader,
            Source::Native { choice, .. } => choice.stem(),
        };
        default_path(&s.profile_dir, name, size)
    } else {
        output.into()
    };
    Ok(Request {
        source,
        size,
        fps: RATES[studio.rate],
        sound,
        brightness,
        watermark: studio.watermark,
        dest,
        default_dest,
        cancelled: Arc::new(AtomicBool::new(false)),
    })
}

fn start(s: &mut Settings) {
    if s.video_export.pending.is_some() || s.stop.load(Ordering::Acquire) {
        return;
    }
    let Some(sender) = &s.video_export.sender else {
        return;
    };
    match request(s) {
        Ok(request) => {
            let token = request.cancelled.clone();
            if sender.try_send(request).is_ok() {
                s.video_export.pending = Some(token);
                s.video_export.status = "Exporting…".into();
            } else {
                s.video_export.status = "Video export worker unavailable.".into();
            }
        }
        Err(error) => s.video_export.status = error,
    }
}

fn renderer_args(r: &Request, shader: Option<&Path>, wav: Option<&Path>) -> Vec<OsString> {
    let Source::Glsl(source) = &r.source else {
        let Source::Native { style, .. } = &r.source else {
            unreachable!()
        };
        let mut args: Vec<OsString> = [
            "--render-frames",
            r.size,
            "--fps",
            &r.fps.to_string(),
            "--raw-rgba",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        match &r.sound {
            Sound::Silent(sec) => args.extend(["--duration".into(), sec.to_string().into()]),
            Sound::Wav(..) => {
                args.extend(["--audio-wav".into(), wav.expect("WAV descriptor").into()])
            }
        }
        args.extend(style.iter().map(OsString::from));
        return args;
    };
    let mut args = vec![
        "--render-frames".into(),
        r.size.into(),
        "--frame-rate".into(),
        r.fps.to_string(),
        "--raw-rgba".into(),
    ];
    let bundle = bundle::path(source);
    match &r.sound {
        Sound::Silent(seconds) => args.extend([
            "--duration".into(),
            seconds.to_string(),
            "--no-audio".into(),
        ]),
        Sound::Wav(_, recipe, controls) => {
            args.push("--audio-reactive".into());
            wire::append_audio_effect_args(&mut args, *recipe, *controls, bundle);
        }
    }
    let mut args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if let Some(wav) = wav {
        args.extend(["--audio-wav".into(), wav.into()]);
    }
    args.extend(["--brightness".into(), r.brightness.to_string().into()]);
    if bundle {
        args.push("--bundle".into());
    }
    args.push(shader.expect("staged GLSL input").into());
    args
}

fn encoder_args(r: &Request, wav: Option<&Path>, temp: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s",
        r.size,
        "-r",
        &r.fps.to_string(),
        "-i",
        "-",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if let Some(wav) = wav {
        // Force the WAV demuxer; a renamed playlist is not a WAV input.
        args.extend(["-f".into(), "wav".into(), "-i".into(), wav.into()]);
        args.extend(["-c:a", "aac", "-b:a", "320k", "-shortest"].map(OsString::from));
    }
    args.extend(
        [
            "-c:v",
            "libx264",
            "-crf",
            "17",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ]
        .map(OsString::from),
    );
    args.push(temp.into());
    args
}

fn open_wav(path: &Path) -> io::Result<File> {
    check_path_text(&path.to_string_lossy(), "WAV")?;
    if !extension(path, "wav") {
        return Err(io::Error::other("Choose a regular .wav file."));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .map_err(|error| stage("Cannot open WAV", error))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Choose a regular .wav file."));
    }
    Ok(file)
}

fn stage(what: &str, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {error}"))
}

fn command(bin: &Path, wav: Option<&File>) -> Command {
    let mut cmd = Command::new(bin);
    native::headless(&mut cmd);
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    if let Some(file) = wav {
        let fd = file.as_raw_fd();
        // SAFETY: fcntl is async-signal-safe. The worker holds the file through
        // both spawns; only these children inherit it, through /proc/self/fd.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    cmd
}

#[derive(Default)]
struct Pipeline {
    renderer: Option<Child>,
    encoder: Option<Child>,
    compositor: Option<Compositor>,
}

impl Pipeline {
    fn poll(&mut self, renderer_label: &str) -> io::Result<bool> {
        if self
            .compositor
            .as_ref()
            .is_some_and(|c| c.worker.is_finished())
        {
            self.compositor.take().unwrap().join()?;
        }
        for (label, child) in [
            (renderer_label, &mut self.renderer),
            ("ffmpeg", &mut self.encoder),
        ] {
            if let Some(process) = child
                && let Some(status) = process.try_wait().map_err(|e| stage(label, e))?
            {
                if !status.success() {
                    return Err(stage(label, status));
                }
                *child = None;
                if label == "ffmpeg"
                    && let Some(compositor) = self.compositor.take()
                {
                    // Normally ffmpeg sees EOF only after the compositor has
                    // finished. A successful but premature ffmpeg exit must
                    // not leave the compositor waiting for a stalled renderer.
                    compositor.stop.store(true, Ordering::Release);
                    compositor.join().map_err(|error| {
                        if error.kind() == io::ErrorKind::Interrupted {
                            io::Error::other("ffmpeg exited before the watermarked stream ended.")
                        } else {
                            error
                        }
                    })?;
                }
            }
        }
        Ok(self.renderer.is_none() && self.encoder.is_none() && self.compositor.is_none())
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        if let Some(compositor) = &self.compositor {
            compositor.stop.store(true, Ordering::Release);
        }
        // Signal both before waiting on either, even if one never reads its pipe.
        for child in [&mut self.renderer, &mut self.encoder]
            .into_iter()
            .flatten()
        {
            let _ = child.kill();
        }
        for child in [&mut self.renderer, &mut self.encoder]
            .into_iter()
            .flatten()
        {
            let _ = child.wait();
        }
        if let Some(compositor) = self.compositor.take() {
            let _ = compositor.join();
        }
    }
}

struct Compositor {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<io::Result<()>>,
}

impl Compositor {
    fn start(mut source: ChildStdout, mut dest: ChildStdin, r: &Request) -> io::Result<Self> {
        let (width, height) = r.size.split_once('x').expect("video preset WxH");
        let (width, height): (usize, usize) = (width.parse().unwrap(), height.parse().unwrap());
        let fps = r.fps;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("video-watermark".into())
            .spawn(move || {
                let source_fd = source.as_raw_fd();
                let dest_fd = dest.as_raw_fd();
                nonblocking(source_fd)?;
                nonblocking(dest_fd)?;
                let mut watermark = Watermark::new(width, height);
                let mut frame = vec![0; width * height * 4];
                let mut frame_idx = 0;
                loop {
                    let mut filled = 0;
                    while filled < frame.len() {
                        let count = transfer(source_fd, libc::POLLIN, &stopping, || {
                            source.read(&mut frame[filled..])
                        })?;
                        if count == 0 {
                            return match (frame_idx, filled) {
                                (_, 1..) => Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "Renderer produced a truncated RGBA frame.",
                                )),
                                (0, 0) => Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "Renderer produced no RGBA frames.",
                                )),
                                _ => Ok(()),
                            };
                        }
                        filled += count;
                    }
                    watermark.composite(&mut frame, frame_idx, fps);
                    let mut written = 0;
                    while written < frame.len() {
                        let count = transfer(dest_fd, libc::POLLOUT, &stopping, || {
                            dest.write(&frame[written..])
                        })?;
                        if count == 0 {
                            return Err(io::ErrorKind::WriteZero.into());
                        }
                        written += count;
                    }
                    frame_idx += 1;
                }
            })?;
        Ok(Self { stop, worker })
    }

    fn join(self) -> io::Result<()> {
        match self.worker.join() {
            Ok(Err(error)) if error.kind() == io::ErrorKind::BrokenPipe => {
                Err(stage("ffmpeg closed the watermarked input pipe", error))
            }
            Ok(result) => result,
            Err(_) => Err(io::Error::other("Video watermark compositor panicked.")),
        }
    }
}

fn nonblocking(fd: std::os::fd::RawFd) -> io::Result<()> {
    // SAFETY: each descriptor is owned by a live child pipe in the compositor.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags == -1 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn transfer(
    fd: std::os::fd::RawFd,
    events: libc::c_short,
    stop: &AtomicBool,
    mut operation: impl FnMut() -> io::Result<usize>,
) -> io::Result<usize> {
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match operation() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let mut ready = libc::pollfd {
                    fd,
                    events,
                    revents: 0,
                };
                // SAFETY: ready points to one valid pollfd. The small timeout
                // bounds shutdown even if a process inherited a pipe end.
                if unsafe { libc::poll(&mut ready, 1, 25) } < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
            result => return result,
        }
    }
}

fn check_stop(r: &Request, stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Acquire) || r.cancelled.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn check_destination(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_file() => Err(io::Error::other("Output must be a regular .mp4 file.")),
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(stage("Cannot check output", error))
        }
        _ => Ok(()),
    }
}

pub(super) fn run(
    renderer: &Path,
    ffmpeg: &Path,
    r: &Request,
    stop: &AtomicBool,
) -> io::Result<PathBuf> {
    check_stop(r, stop)?;
    check_path_text(&r.dest.to_string_lossy(), "MP4 output")?;
    if !r.dest.is_absolute() || !extension(&r.dest, "mp4") {
        return Err(io::Error::other(
            "Enter an absolute output path ending in .mp4.",
        ));
    }
    let dir = r.dest.parent().expect("absolute MP4 path has a parent");
    let wav = match &r.sound {
        Sound::Wav(path, ..) => Some(open_wav(path)?),
        Sound::Silent(_) => None,
    };
    let wav_path = wav
        .as_ref()
        .map(|file| PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd())));
    let shader = r.source.staged_shader()?;
    let (renderer, label) = match &r.source {
        Source::Glsl(_) => (renderer, "PaperToy"),
        Source::Native { choice, bin, .. } => (bin.as_path(), choice.label()),
    };
    if r.default_dest {
        controller::private_dir(
            dir.parent()
                .expect("default export has a profile directory"),
        )?;
        controller::private_dir(dir)?;
    }
    check_destination(&r.dest)?;
    let temp = tempfile::Builder::new()
        .prefix(".runepaper-video-")
        .suffix(".mp4")
        .tempfile_in(dir)
        .map_err(|e| stage("Cannot create output in destination folder", e))?;
    check_stop(r, stop)?;

    // Declare the pipeline last so both children are reaped before temporary files are removed.
    let mut pipeline = Pipeline::default();
    let mut child = command(renderer, wav.as_ref())
        .args(renderer_args(
            r,
            shader.as_ref().map(|f| f.path()),
            wav_path.as_deref(),
        ))
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| stage(&format!("Cannot start {label}"), e))?;
    let frames = child.stdout.take().expect("piped stdout");
    pipeline.renderer = Some(child);
    check_stop(r, stop)?;
    let mut encoder = command(ffmpeg, wav.as_ref());
    encoder
        .args(encoder_args(r, wav_path.as_deref(), temp.path()))
        .stdout(Stdio::null());
    let start_encoder = move |input| {
        // Drop the command immediately after spawn, including any pipe end
        // held in its configuration on the unchecked direct path.
        let mut encoder = encoder;
        encoder
            .stdin(input)
            .spawn()
            .map_err(|e| stage("Cannot start ffmpeg", e))
    };
    if r.watermark {
        let mut child = start_encoder(Stdio::piped())?;
        let input = child.stdin.take().expect("piped stdin");
        pipeline.encoder = Some(child);
        pipeline.compositor = Some(
            Compositor::start(frames, input, r)
                .map_err(|e| stage("Cannot start watermark compositor", e))?,
        );
    } else {
        pipeline.encoder = Some(start_encoder(frames.into())?);
    }

    loop {
        check_stop(r, stop)?;
        if pipeline.poll(label)? {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if fs::metadata(temp.path())?.len() == 0 {
        return Err(io::Error::other("ffmpeg produced no video."));
    }
    check_stop(r, stop)?;
    // Another process may have created a special file while we were encoding.
    check_destination(&r.dest)?;
    temp.persist(&r.dest)
        .map_err(|e| stage("Cannot replace output", e.error))?;
    Ok(r.dest.clone())
}

pub(super) fn card(s: &Settings, k: &Kit) -> El {
    let studio = &s.video_export;
    let busy = studio.pending.is_some();
    let shader = s.available();
    let choices = Choice::choices(s);
    let labels: Vec<_> = choices.iter().map(|c| c.label()).collect();
    let size = PRESETS[studio.preset].1;
    let label = |value: &str| text(value).wrap().font(k.ty.ui).color(k.c.text_muted);
    let target = if studio.choice == Choice::Glsl {
        shader.and_then(|p| p.file_name()).map_or_else(
            || "No Local shader selected. Choose one in Wallpaper → Local.".into(),
            |name| format!("Selected Local shader: {}", name.to_string_lossy()),
        )
    } else {
        format!("Selected source: {} wallpaper draft", studio.choice.label())
    };
    let output_source = if studio.choice == Choice::Glsl {
        shader.map(|p| p.as_path())
    } else {
        Some(studio.choice.stem())
    };
    let output_hint = output_source.map(|path| {
        default_path(&s.profile_dir, path, size)
            .display()
            .to_string()
    });
    let card = crate::settings::section_card(k, "Export Video (WAV → MP4)")
        .key("video-studio")
        .child(label(&target).key("video-local-target"))
        .children(studio.sender.is_none().then(|| {
            label(if studio.checked {
                "Install ffmpeg on PATH to export MP4 videos"
            } else {
                "Checking for ffmpeg…"
            })
            .live_region(LiveRegion::Polite)
        }))
        .child(
            Button::new(if studio.expanded {
                "Hide export options"
            } else {
                "Show export options"
            })
            .variant(ButtonVariant::Neutral)
            .disabled(busy)
            .on_press(|s: &mut Settings| s.video_export.expanded = !s.video_export.expanded)
            .build(k)
            .key("video-options")
            .expanded(studio.expanded)
            .press_on_return(),
        );
    let card = if studio.expanded {
        card.child(SegmentedControl::new(&labels, choices.iter().position(|&c| c == studio.choice))
            .label("Video source").fit().on_pick(move |s: &mut Settings, i, _| s.video_export.choice = choices[i])
            .build(k).key("video-source"))
        .child(label("Renders offline. Uses only the WAV you choose, never live desktop audio or a microphone."))
        .child(TextInput::new(&studio.wav).label("WAV file path (optional)")
            .placeholder("Leave blank for a silent video").on_edit(|s: &mut Settings| &mut s.video_export.wav).build(k).key("video-wav"))
        .child(label("Resolution"))
        .child(SegmentedControl::new(&PRESETS.map(|(label, _)| label), Some(studio.preset))
            .label("Video resolution").fit()
            .on_pick(|s: &mut Settings, i, _| s.video_export.preset = i).build(k))
        .child(label("Frames per second"))
        .child(SegmentedControl::new(&["30", "60"], Some(studio.rate)).label("Video frames per second").fit()
            .on_pick(|s: &mut Settings, i, _| s.video_export.rate = i).build(k))
        .child(Checkbox::new(studio.watermark).label("Animated RunePaper watermark").disabled(busy)
            .on_toggle(|s: &mut Settings| s.video_export.watermark = !s.video_export.watermark)
            .build(k).key("video-watermark"))
        .children(studio.wav.text.trim().is_empty().then(|| TextInput::new(&studio.duration)
            .label("Silent duration in seconds (1–600)").width(Some(120.))
            .on_edit(|s: &mut Settings| &mut s.video_export.duration).build(k).key("video-duration")))
        .child(TextInput::new(&studio.output).label("Output MP4 path")
            .placeholder(output_hint.as_deref().unwrap_or("Enter an absolute .mp4 path"))
            .on_edit(|s: &mut Settings| &mut s.video_export.output).build(k).key("video-output"))
        .child(label("Leave the output blank to save under your profile’s exports folder. An existing MP4 is replaced only after a successful export."))
        .child(row().gap(8.).flex_wrap().child(Button::new("Export MP4")
            .variant(ButtonVariant::Contrast).disabled(busy || (studio.choice == Choice::Glsl && shader.is_none()) || studio.sender.is_none())
            .on_press(start).build(k).key("video-export").press_on_return())
            .children(busy.then(|| Button::new("Cancel").variant(ButtonVariant::Neutral)
                .on_press(|s: &mut Settings| s.video_export.cancel()).build(k).key("video-cancel").press_on_return())))
    } else {
        card
    };
    card.children((!studio.status.is_empty()).then(|| {
        label(&studio.status)
            .key("video-status")
            .live_region(LiveRegion::Polite)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        ffi::CString,
        os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink},
        thread,
        time::Instant,
    };

    fn fixture(dir: &Path) -> Request {
        let shader = dir.join("Mixed Case.glsl");
        fs::write(
            &shader,
            "void mainImage(out vec4 c, in vec2 p) { c = vec4(1.0); }",
        )
        .unwrap();
        Request {
            source: Source::Glsl(shader),
            size: PRESETS[0].1,
            fps: 30,
            sound: Sound::Silent(10),
            brightness: 87,
            watermark: false,
            dest: dir.join("movie.mp4"),
            default_dest: false,
            cancelled: Arc::default(),
        }
    }

    #[test]
    fn offline_commands_only_take_wav_or_duration_and_forward_effects() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = fixture(dir.path());
        let shader = Path::new("/shader with spaces.glsl");
        let tmp = Path::new("/path/.temp.mp4");
        assert_eq!(
            renderer_args(&r, Some(shader), None),
            [
                "--render-frames",
                "1920x1080",
                "--frame-rate",
                "30",
                "--raw-rgba",
                "--duration",
                "10",
                "--no-audio",
                "--brightness",
                "87",
                "/shader with spaces.glsl"
            ]
        );
        assert_eq!(
            encoder_args(&r, None, tmp),
            [
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                "1920x1080",
                "-r",
                "30",
                "-i",
                "-",
                "-c:v",
                "libx264",
                "-crf",
                "17",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "/path/.temp.mp4"
            ]
        );
        let wav = Path::new("/tone with spaces.wav");
        r.sound = Sound::Wav(
            wav.into(),
            AudioRecipe::SoftGlow,
            AudioControls {
                visual_reactive: true,
                visual_style: papertoy_profile_store::AudioVisualStyle::Drift,
                visual_strength_percent: 125,
                recipe_strength_percent: 65,
                bind_audio_channel0: true,
                ..Default::default()
            },
        );
        r.size = PRESETS[1].1;
        r.fps = 60;
        assert_eq!(
            renderer_args(&r, Some(shader), Some(wav)),
            [
                "--render-frames",
                "1080x1920",
                "--frame-rate",
                "60",
                "--raw-rgba",
                "--audio-reactive",
                "--audio-visual-reactive",
                "--audio-visual-strength",
                "1.25",
                "--audio-visual-style",
                "drift",
                "--audio-recipe",
                "soft-glow",
                "--audio-recipe-strength",
                "0.65",
                "--channel",
                "0=audio",
                "--audio-wav",
                "/tone with spaces.wav",
                "--brightness",
                "87",
                "/shader with spaces.glsl"
            ]
        );
        assert_eq!(
            encoder_args(&r, Some(wav), tmp),
            [
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                "1080x1920",
                "-r",
                "60",
                "-i",
                "-",
                "-f",
                "wav",
                "-i",
                "/tone with spaces.wav",
                "-c:a",
                "aac",
                "-b:a",
                "320k",
                "-shortest",
                "-c:v",
                "libx264",
                "-crf",
                "17",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "/path/.temp.mp4"
            ]
        );
        assert_eq!(
            default_path(dir.path(), Path::new("Mixed Case.glsl"), r.size),
            dir.path().join("exports/Mixed Case-1080x1920.mp4")
        );
    }

    #[test]
    fn absent_ffmpeg_disables_export_and_still_names_the_local_target() {
        let dir = tempfile::tempdir().unwrap();
        assert!(native::discover("ffmpeg", None, None, Some(dir.path().as_os_str())).is_none());
        let mut s = Settings::default();
        let r = fixture(dir.path());
        let Source::Glsl(shader) = r.source else {
            unreachable!()
        };
        s.draft = Some(shader.clone());
        s.listing = Arc::new(crate::catalog::Listing {
            files: vec![shader],
            ..Default::default()
        });
        s.video_export.discovered(None);
        s.video_export.expanded = true;
        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, crate::appearance::kit(true, false)),
            (900., 800.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        let tree = rt.accessibility_tree();
        assert!(
            tree.nodes
                .iter()
                .any(|(_, n)| n.value() == Some("Install ffmpeg on PATH to export MP4 videos"))
        );
        assert!(
            tree.nodes
                .iter()
                .any(|(_, n)| n.value() == Some("Selected Local shader: Mixed Case.glsl"))
        );
        assert!(
            tree.nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Export MP4") && n.is_disabled())
        );
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        rt.update(|s, _| {
            s.draft = None;
            s.video_export.discovered(Some(tx));
        });
        rt.frame(0.);
        assert!(
            rt.accessibility_tree()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Export MP4") && n.is_disabled())
        );
    }

    #[test]
    fn native_sources_use_only_offline_flags_and_snapshot_the_draft() {
        let root = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.profile_dir = root.path().into();
        assert_eq!(Choice::choices(&s).len(), 1);
        s.pipes_renderer = Some("/paperpipes".into());
        s.drop_renderer = Some("/paperdrop".into());
        assert_eq!(
            Choice::choices(&s)
                .iter()
                .map(|c| c.label())
                .collect::<Vec<_>>(),
            ["GLSL Shader", "3D Pipes", "MilkDrop"]
        );
        let wav = Path::new("/recorded.wav");
        for choice in [Choice::Pipes, Choice::Drop] {
            s.video_export.choice = choice;
            s.video_export.wav = TextEdit::new(wav.display().to_string());
            let req = request(&s).unwrap();
            assert!(
                req.dest
                    .ends_with(format!("exports/{}-1920x1080.mp4", choice.stem().display()))
            );
            let args = renderer_args(&req, None, Some(wav));
            assert_eq!(
                args[..7],
                [
                    "--render-frames",
                    "1920x1080",
                    "--fps",
                    "30",
                    "--raw-rgba",
                    "--audio-wav",
                    "/recorded.wav"
                ]
            );
            assert!(!args.iter().any(|x| {
                [
                    "--audio",
                    "--audio-source",
                    "--status-fd",
                    "--output",
                    "--live-control",
                ]
                .iter()
                .any(|flag| x == *flag)
            }));
            assert!(args.iter().any(|word| word
                == if choice == Choice::Pipes {
                    "--theme"
                } else {
                    "--blend-mode"
                }));
            s.video_export.wav = TextEdit::default();
            let req = request(&s).unwrap();
            assert_eq!(
                renderer_args(&req, None, None)[..7],
                [
                    "--render-frames",
                    "1920x1080",
                    "--fps",
                    "30",
                    "--raw-rgba",
                    "--duration",
                    "10"
                ]
            );
        }
    }

    #[test]
    fn invalid_wav_and_output_fail_before_either_child_starts() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = fixture(dir.path());
        let tool = dir.path().join("no-such-tool");
        r.dest = "relative.mp4".into();
        assert!(
            run(&tool, &tool, &r, &AtomicBool::new(false))
                .unwrap_err()
                .to_string()
                .contains("absolute output")
        );
        r.dest = dir.path().join("output.mp4");
        let wav = dir.path().join("not-a-file.wav");
        fs::create_dir(&wav).unwrap();
        r.sound = Sound::Wav(wav, Default::default(), Default::default());
        assert!(
            run(&tool, &tool, &r, &AtomicBool::new(false))
                .unwrap_err()
                .to_string()
                .contains("regular .wav")
        );
        assert!(!r.dest.exists());
    }

    fn mock(dir: &Path, name: &str, code: &str) -> PathBuf {
        let path = dir.join(name);
        let python = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        fs::write(&path, format!("{python}\nimport os, pathlib, signal, sys, time\nroot = pathlib.Path(sys.argv[0]).parent\n{code}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn ready(path: &Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            if let Ok(value) = fs::read_to_string(path)
                && !value.is_empty()
            {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "{} never appeared",
                path.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn no_temp(dir: &Path) {
        assert!(!fs::read_dir(dir).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".runepaper-video-")
        }));
    }

    #[test]
    fn wav_and_output_paths_reject_controls_before_trimming_and_in_worker() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut s = Settings::default();
        s.video_export.choice = Choice::Pipes;
        s.pipes_renderer = Some(root.join("never-started"));
        let tool = root.join("never-started");
        for control in ['\n', '\t', '\0', '\u{0085}'] {
            for raw in [
                format!("{control}/clean.wav"),
                format!("/not{control}clean.wav"),
                control.to_string(),
            ] {
                s.video_export.wav = TextEdit::new(raw);
                assert!(
                    request(&s)
                        .err()
                        .unwrap()
                        .contains("WAV path must not contain control characters")
                );
            }
            s.video_export.wav = TextEdit::default();
            for raw in [
                format!("/clean.mp4{control}"),
                format!("/not{control}clean.mp4"),
                control.to_string(),
            ] {
                s.video_export.output = TextEdit::new(raw);
                assert!(
                    request(&s)
                        .err()
                        .unwrap()
                        .contains("MP4 output path must not contain control characters")
                );
            }
            s.video_export.output = TextEdit::default();

            let mut r = fixture(root);
            let wav = root.join(format!("tone{control}clip.wav"));
            if control != '\0' {
                fs::write(&wav, b"fixture").unwrap();
            }
            r.sound = Sound::Wav(wav, Default::default(), Default::default());
            let error = run(&tool, &tool, &r, &AtomicBool::new(false)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(
                error
                    .to_string()
                    .contains("WAV path must not contain control characters")
            );

            // A default destination (derived from a Local filename) bypasses
            // the text field. The worker must still reject the effective path.
            r.dest = default_path(root, Path::new(&format!("not{control}clean.glsl")), r.size);
            r.default_dest = true;
            r.sound = Sound::Silent(1);
            let error = run(&tool, &tool, &r, &AtomicBool::new(false)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(
                error
                    .to_string()
                    .contains("MP4 output path must not contain control characters")
            );
            assert!(!root.join("exports").exists());
            no_temp(root);
        }
    }

    #[test]
    fn late_fifo_or_symlink_survives_export_and_temporary_output_is_removed() {
        for fifo in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let r = fixture(root);
            let dest = r.dest.clone();
            let target = root.join("keep.txt");
            fs::write(&target, b"untouched").unwrap();
            let renderer = mock(root, "renderer", "print('raw frames', flush=True)");
            let encoder = mock(
                root,
                "encoder",
                "assert sys.stdin.buffer.readline() == b'raw frames\\n'\npathlib.Path(sys.argv[-1]).write_bytes(b'encoded video')\n(root / 'encoder-ready').write_text('yes')\nfor _ in range(400):\n    if (root / 'release').exists(): break\n    time.sleep(.01)\nelse: sys.exit(9)",
            );
            let worker =
                thread::spawn(move || run(&renderer, &encoder, &r, &AtomicBool::new(false)));
            ready(&root.join("encoder-ready"));
            if fifo {
                let name = CString::new(dest.as_os_str().as_encoded_bytes()).unwrap();
                // SAFETY: name is a live, NUL-terminated path in the test's private directory.
                assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            } else {
                symlink(&target, &dest).unwrap();
            }
            let before = dest.symlink_metadata().unwrap();
            fs::write(root.join("release"), b"yes").unwrap();
            let error = worker.join().unwrap().unwrap_err();
            assert!(error.to_string().contains("regular .mp4"), "{error}");
            let after = dest.symlink_metadata().unwrap();
            assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
            if fifo {
                assert!(after.file_type().is_fifo());
            } else {
                assert_eq!(dest.read_link().unwrap(), target);
            }
            assert_eq!(fs::read(&target).unwrap(), b"untouched");
            no_temp(root);
        }
    }

    #[test]
    fn output_is_replaced_atomically_only_after_both_processes_succeed() {
        for exit in [0, 7] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let r = fixture(root);
            let dest = r.dest.clone();
            fs::write(&dest, b"previous output").unwrap();
            let mut old = File::open(&dest).unwrap();
            let renderer = mock(
                root,
                "renderer",
                &format!(
                    "print('raw frames', flush=True)\nwhile not (root / 'release').exists(): time.sleep(.01)\nsys.exit({exit})"
                ),
            );
            let encoder = mock(
                root,
                "encoder",
                "assert sys.stdin.buffer.readline() == b'raw frames\\n'\npathlib.Path(sys.argv[-1]).write_bytes(b'encoded video')\n(root / 'encoder-ready').write_text('yes')",
            );
            let worker =
                thread::spawn(move || run(&renderer, &encoder, &r, &AtomicBool::new(false)));
            ready(&root.join("encoder-ready"));
            assert_eq!(fs::read(&dest).unwrap(), b"previous output");
            fs::write(root.join("release"), "yes").unwrap();
            if exit == 0 {
                assert_eq!(worker.join().unwrap().unwrap(), dest);
                assert_eq!(fs::read(&dest).unwrap(), b"encoded video");
            } else {
                assert!(
                    worker
                        .join()
                        .unwrap()
                        .unwrap_err()
                        .to_string()
                        .contains("PaperToy")
                );
                assert_eq!(fs::read(&dest).unwrap(), b"previous output");
            }
            assert_eq!(io::read_to_string(&mut old).unwrap(), "previous output");
            no_temp(root);
        }
    }

    #[test]
    fn watermark_rejects_a_truncated_trailing_frame_and_preserves_the_movie() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut r = fixture(root);
        r.watermark = true;
        fs::write(&r.dest, b"previous output").unwrap();
        let renderer = mock(
            root,
            "renderer",
            "sys.stdout.buffer.write(b'\\xff' * (1920 * 1080 * 4 + 17))",
        );
        let encoder = mock(
            root,
            "encoder",
            "assert len(sys.stdin.buffer.read()) == 1920 * 1080 * 4\npathlib.Path(sys.argv[-1]).write_bytes(b'partial')",
        );
        let err = run(&renderer, &encoder, &r, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert!(err.to_string().contains("truncated RGBA frame"), "{err}");
        assert_eq!(fs::read(&r.dest).unwrap(), b"previous output");
        no_temp(root);
    }

    #[test]
    fn watermark_stops_and_reaps_a_stalled_renderer_when_encoder_exits_early() {
        for (exit, sending_frame) in [(0, false), (7, false), (0, true), (7, true)] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut r = fixture(root);
            r.watermark = true;
            let dest = r.dest.clone();
            let send = if sending_frame {
                "sys.stdout.buffer.write(b'\\xff' * (1920 * 1080 * 4))"
            } else {
                "pass"
            };
            let recv = if sending_frame {
                "assert os.read(0, 1)"
            } else {
                "pass"
            };
            let renderer = mock(
                root,
                "renderer",
                &format!(
                    "(root / 'renderer-pid').write_text(str(os.getpid()))\n{send}\nwhile True: time.sleep(1)"
                ),
            );
            let encoder = mock(
                root,
                "encoder",
                &format!(
                    "while not (root / 'renderer-pid').exists(): time.sleep(.01)\n(root / 'encoder-pid').write_text(str(os.getpid()))\n{recv}\npathlib.Path(sys.argv[-1]).write_bytes(b'partial')\nsys.exit({exit})"
                ),
            );
            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = Arc::clone(&stop);
            let worker = thread::spawn(move || run(&renderer, &encoder, &r, &worker_stop));
            let began = Instant::now();
            while !worker.is_finished() && began.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(10));
            }
            stop.store(true, Ordering::Release);
            let error = worker.join().unwrap().unwrap_err().to_string();
            assert!(
                (sending_frame && error.contains("ffmpeg closed the watermarked input pipe"))
                    || error.contains(if exit == 0 {
                        "ffmpeg exited before"
                    } else {
                        "ffmpeg: exit status: 7"
                    }),
                "{error}"
            );
            for pid in [
                ready(&root.join("renderer-pid")),
                ready(&root.join("encoder-pid")),
            ] {
                assert!(!Path::new("/proc").join(pid).exists());
            }
            assert!(!dest.exists());
            no_temp(root);
        }
    }

    #[test]
    fn cancel_and_quit_kill_and_reap_both_stalled_children() {
        for (watermark, quit) in [(false, false), (false, true), (true, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut r = fixture(root);
            r.watermark = watermark;
            let dest = r.dest.clone();
            let mut s = Settings::default();
            s.video_export.pending = Some(r.cancelled.clone());
            let (live, done) = std::sync::mpsc::channel();
            s.quit_workers = Some(done);
            let stop = s.stop.clone();
            let renderer = mock(
                root,
                "renderer",
                "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n(root / 'renderer-pid').write_text(str(os.getpid()))\nwhile True: time.sleep(1)",
            );
            let encoder = mock(
                root,
                "encoder",
                "signal.signal(signal.SIGTERM, signal.SIG_IGN)\npathlib.Path(sys.argv[-1]).write_bytes(b'partial')\n(root / 'encoder-pid').write_text(str(os.getpid()))\nwhile True: time.sleep(1)",
            );
            let worker = thread::spawn(move || {
                let _live = live;
                run(&renderer, &encoder, &r, &stop)
            });
            let pids = [
                ready(&root.join("renderer-pid")),
                ready(&root.join("encoder-pid")),
            ];
            let began = Instant::now();
            if quit {
                crate::quit(&mut s);
                assert!(
                    pids.iter()
                        .all(|pid| !Path::new("/proc").join(pid).exists())
                );
                no_temp(root);
            } else {
                s.video_export.cancel();
            }
            assert_eq!(
                worker.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            assert!(began.elapsed() < Duration::from_secs(2));
            assert!(
                pids.iter()
                    .all(|pid| !Path::new("/proc").join(pid).exists())
            );
            assert!(!dest.exists());
            no_temp(root);
        }
    }
}
