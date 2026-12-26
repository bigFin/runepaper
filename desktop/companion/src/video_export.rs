// SPDX-License-Identifier: GPL-3.0-only
//! Explicit offline export. This worker neither owns nor commands wallpaper playback.
use crate::{
    audio_preferences::{RECIPES, VISUAL_STYLES},
    bundle, community, controller, native, paperx,
    settings::Settings,
    watermark::Watermark,
    wire,
};
use papertoy_profile_store::{
    AudioControls, AudioMode, AudioRecipe, AudioVisualStyle, BundleRef, Engine, PaperToyContent,
    WallpaperProfile,
};
use rune::{El, FileDialogOptions, LiveRegion, TextEdit, Tx, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, Kit, SegmentedControl, Select, SelectAppearance, TextInput,
};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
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
enum Target {
    #[default]
    Draft,
    Scene,
    Community,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Scene,
    Monitor,
    Community,
    Recipe,
    Visual,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Choice {
    #[default]
    Glsl,
    Pipes,
    Drop,
    PaperX,
}

impl Choice {
    fn label(self) -> &'static str {
        match self {
            Self::Glsl => "GLSL Shader",
            Self::Pipes => "3D Pipes",
            Self::Drop => "MilkDrop",
            Self::PaperX => paperx::TITLE,
        }
    }
    fn stem(self) -> &'static Path {
        Path::new(match self {
            Self::Glsl => "shader",
            Self::Pipes => "3d-pipes",
            Self::Drop => "milkdrop",
            Self::PaperX => "xscreensaver",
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
        if s.paperx_renderer.is_some() {
            available.push(Self::PaperX);
        }
        available
    }
}

enum Source {
    Glsl(PathBuf),
    Snapshot {
        name: PathBuf,
        payload: Payload,
    },
    Native {
        choice: Choice,
        bin: PathBuf,
        style: Vec<String>,
    },
}

enum Payload {
    Shader(std::borrow::Cow<'static, str>),
    Bundle(PathBuf, BundleRef),
    BundledGraph(&'static [u8]),
}

impl Source {
    fn staged_shader(&self) -> io::Result<Option<tempfile::NamedTempFile>> {
        let bytes = match self {
            Self::Glsl(path) => {
                wire::read_library_source(path).map_err(|e| stage("Cannot read Local shader", e))?
            }
            Self::Snapshot {
                payload: Payload::Shader(text),
                ..
            } => text.as_bytes().to_vec(),
            Self::Snapshot {
                payload: Payload::Bundle(dir, snapshot),
                ..
            } => wire::read_snapshot(dir, snapshot).map_err(io::Error::other)?,
            Self::Snapshot {
                payload: Payload::BundledGraph(bytes),
                ..
            } => bytes.to_vec(),
            Self::Native { .. } => return Ok(None),
        };
        let mut shader = tempfile::Builder::new()
            .prefix("runepaper-video-shader-")
            .tempfile()?;
        shader.write_all(&bytes)?;
        Ok(Some(shader))
    }

    fn choice(&self) -> Choice {
        match self {
            Self::Native { choice, .. } => *choice,
            _ => Choice::Glsl,
        }
    }

    fn name(&self) -> &Path {
        match self {
            Self::Glsl(path) | Self::Snapshot { name: path, .. } => path,
            Self::Native { choice, .. } => choice.stem(),
        }
    }

    fn is_bundle(&self) -> bool {
        match self {
            Self::Glsl(path) => bundle::path(path),
            Self::Snapshot { payload, .. } => {
                matches!(payload, Payload::Bundle(..) | Payload::BundledGraph(..))
            }
            Self::Native { .. } => false,
        }
    }
}

pub(super) struct Request {
    source: Source,
    size: &'static str,
    fps: u8,
    sound: Sound,
    clip: Option<u16>,
    brightness: u8,
    watermark: bool,
    background: Option<PathBuf>,
    dest: PathBuf,
    default_dest: bool,
    pub cancelled: Arc<AtomicBool>,
}

pub struct Studio {
    choice: Choice,
    target: Target,
    scene: Option<String>,
    monitor: Option<String>,
    community: Option<String>,
    menu: Option<Menu>,
    recipe: Option<AudioRecipe>,
    visual: Option<AudioVisualStyle>,
    wav: TextEdit,
    clip: TextEdit,
    background: TextEdit,
    duration: TextEdit,
    output: TextEdit,
    preset: usize,
    rate: usize,
    watermark: bool,
    paperx_test_beat: bool,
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
            target: Target::Draft,
            scene: None,
            monitor: None,
            community: None,
            menu: None,
            recipe: None,
            visual: None,
            wav: TextEdit::default(),
            clip: TextEdit::default(),
            background: TextEdit::default(),
            duration: TextEdit::new("10"),
            output: TextEdit::default(),
            preset: 0,
            rate: 0,
            watermark: false,
            paperx_test_beat: false,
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

fn scene_source(
    s: &Settings,
) -> Result<(Source, Option<(AudioRecipe, AudioControls, u8)>), String> {
    let studio = &s.video_export;
    let scene = studio
        .scene
        .as_deref()
        .and_then(|key| s.scenes.get(key))
        .ok_or("Choose a saved scene first.")?;
    let engine = scene
        .export_engine(studio.monitor.as_deref())
        .ok_or("Choose a monitor assignment first.")?;
    let (choice, bin, style) = match engine {
        Engine::PaperToy {
            content,
            brightness,
            audio,
        } => {
            let (name, payload) = match content {
                PaperToyContent::Glsl {
                    shader_path,
                    shader_source,
                } => (shader_path, Payload::Shader(shader_source.clone().into())),
                PaperToyContent::Bundle { origin, snapshot } => (
                    origin,
                    Payload::Bundle(s.profile_dir.clone(), snapshot.clone()),
                ),
            };
            let (recipe, controls) = if audio.mode != AudioMode::Off || audio.beat_clock.enabled {
                (audio.recipe, audio.controls)
            } else {
                Default::default()
            };
            return Ok((
                Source::Snapshot {
                    name: name.into(),
                    payload,
                },
                Some((recipe, controls, *brightness)),
            ));
        }
        Engine::Pipes { .. } => (
            Choice::Pipes,
            s.pipes_renderer.clone().ok_or(crate::pipes::MISSING)?,
            crate::pipes::style(engine),
        ),
        Engine::Drop { .. } => {
            let bin = s.drop_renderer.clone().ok_or(crate::drop::MISSING)?;
            let style = crate::drop::style_at(&bin, engine);
            (Choice::Drop, bin, style)
        }
        Engine::PaperX { .. } => (
            Choice::PaperX,
            s.paperx_renderer.clone().ok_or(paperx::MISSING)?,
            paperx::scene_export_style(engine),
        ),
    };
    Ok((
        Source::Native {
            choice,
            bin,
            style: style.map_err(|e| e.to_string())?,
        },
        None,
    ))
}

fn draft_source(s: &Settings) -> Result<Source, String> {
    if s.video_export.choice == Choice::Glsl && s.editor.open && s.editor.dirty() {
        return Err("Save or discard your Local edits before exporting.".into());
    }
    Ok(match s.video_export.choice {
        Choice::Glsl => Source::Glsl(
            s.available()
                .cloned()
                .ok_or("Choose a Local shader first.")?,
        ),
        Choice::Pipes => Source::Native {
            choice: Choice::Pipes,
            bin: s.pipes_renderer.clone().ok_or(crate::pipes::MISSING)?,
            style: crate::pipes::style(&s.pipes.engine_for(false)?).map_err(|e| e.to_string())?,
        },
        Choice::Drop => {
            let bin = s.drop_renderer.clone().ok_or(crate::drop::MISSING)?;
            let style = crate::drop::style_at(&bin, &s.drop_draft.engine(true)?)
                .map_err(|e| e.to_string())?;
            Source::Native {
                choice: Choice::Drop,
                bin,
                style,
            }
        }
        Choice::PaperX => Source::Native {
            choice: Choice::PaperX,
            bin: s.paperx_renderer.clone().ok_or(paperx::MISSING)?,
            style: paperx::style(&s.paperx_draft.preview_engine()).map_err(|e| e.to_string())?,
        },
    })
}

fn community_source(studio: &Studio) -> Result<Source, String> {
    let id = studio
        .community
        .as_deref()
        .ok_or("Choose a Community shader first.")?;
    if let Some(bytes) = community::favorite_bundle(id) {
        return Ok(Source::Snapshot {
            name: format!("{id}.ptbundle").into(),
            payload: Payload::BundledGraph(bytes),
        });
    }
    let source = community::favorite_source(id).ok_or("Choose a Community shader first.")?;
    Ok(Source::Snapshot {
        name: format!("{id}.glsl").into(),
        payload: Payload::Shader(source.into()),
    })
}

fn duration(text: &str) -> Option<u16> {
    text.trim()
        .parse()
        .ok()
        .filter(|value| (1..=600).contains(value))
}

fn request(s: &Settings) -> Result<Request, String> {
    let studio = &s.video_export;
    let choice = target_choice(s);
    let wav = if choice == Some(Choice::PaperX) {
        ""
    } else {
        check_path_text(&studio.wav.text, "WAV").map_err(|e| e.to_string())?;
        studio.wav.text.trim()
    };
    check_path_text(&studio.output.text, "MP4 output").map_err(|e| e.to_string())?;
    let background = if choice == Some(Choice::Glsl) {
        check_path_text(&studio.background.text, "Background image").map_err(|e| e.to_string())?;
        let path = studio.background.text.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    } else {
        None
    };
    let (mut source, saved_audio) = match studio.target {
        Target::Draft => (draft_source(s)?, None),
        Target::Scene => scene_source(s)?,
        Target::Community => (community_source(studio)?, None),
    };
    if studio.paperx_test_beat
        && let Source::Native {
            choice: Choice::PaperX,
            style,
            ..
        } = &mut source
    {
        style.push("--test-beat".into());
    }
    let choice = source.choice();
    let clip = if !wav.is_empty() && !studio.clip.text.trim().is_empty() {
        Some(
            duration(&studio.clip.text)
                .ok_or("Enter a whole clip length from 1 to 600 seconds, or leave it blank.")?,
        )
    } else {
        None
    };
    let size = PRESETS[studio.preset].1;
    let (sound, brightness) = if wav.is_empty() {
        let duration = duration(&studio.duration.text)
            .ok_or("Enter a whole duration from 1 to 600 seconds.")?;
        let brightness = if let Some((_, _, brightness)) = saved_audio {
            brightness
        } else if choice == Choice::Glsl {
            s.brightness.percent()?
        } else {
            100
        };
        (Sound::Silent(duration), brightness)
    } else {
        let (mut recipe, mut controls, brightness) = if let Some(saved_audio) = saved_audio {
            saved_audio
        } else if choice == Choice::Glsl {
            if studio.recipe.is_some() && studio.visual.is_some() {
                (
                    Default::default(),
                    Default::default(),
                    s.brightness.percent()?,
                )
            } else {
                let local = match &source {
                    Source::Glsl(shader) => Some(shader.as_path()),
                    _ => None,
                };
                let (_, recipe, controls, brightness) = s.preview_draft(local)?;
                (recipe, controls, brightness)
            }
        } else {
            (Default::default(), Default::default(), 100)
        };
        if choice == Choice::Glsl {
            if let Some(override_recipe) = studio.recipe {
                recipe = override_recipe;
                controls.recipe_strength_percent = recipe
                    .new_recipe_strength()
                    .unwrap_or_else(|| AudioControls::default().recipe_strength_percent);
            }
            if let Some(style) = studio.visual {
                controls.visual_reactive = true;
                controls.visual_style = style;
                controls.visual_strength_percent = AudioControls::default().visual_strength_percent;
            }
        }
        (Sound::Wav(wav.into(), recipe, controls), brightness)
    };
    let output = studio.output.text.trim();
    let default_dest = output.is_empty();
    let dest = if default_dest {
        default_path(&s.profile_dir, source.name(), size)
    } else {
        output.into()
    };
    Ok(Request {
        source,
        size,
        fps: RATES[studio.rate],
        sound,
        clip,
        brightness,
        watermark: studio.watermark,
        background,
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

fn browse_background(s: &mut Settings, tx: &mut Tx) {
    if s.video_export.pending.is_some() || target_choice(s) != Some(Choice::Glsl) {
        return;
    }
    tx.open_file(
        FileDialogOptions {
            title: "Choose a background image".into(),
            ..Default::default()
        }
        .filter(
            "Background images",
            &["png", "jpg", "jpeg", "webp", "PNG", "JPG", "JPEG", "WEBP"],
        ),
        |s: &mut Settings, result, _| {
            if target_choice(s) != Some(Choice::Glsl) {
                return;
            }
            let studio = &mut s.video_export;
            if studio.pending.is_some() {
                return;
            }
            match result {
                Ok(Some(path)) => match path.to_str() {
                    Some(path) => studio.background = TextEdit::new(path),
                    None => studio.status = "The background image path must be UTF-8.".into(),
                },
                Ok(None) => (),
                Err(e) => studio.status = format!("Cannot choose a background image: {e}"),
            }
        },
    );
}

fn renderer_args(
    r: &Request,
    shader: Option<&Path>,
    wav: Option<&Path>,
    clip: Option<u16>,
) -> Vec<OsString> {
    if let Source::Native { style, .. } = &r.source {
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
                args.extend(["--audio-wav".into(), wav.expect("WAV descriptor").into()]);
                if let Some(clip) = clip {
                    args.extend(["--duration".into(), clip.to_string().into()]);
                }
            }
        }
        args.extend(style.iter().map(OsString::from));
        return args;
    }
    let mut args = vec![
        "--render-frames".into(),
        r.size.into(),
        "--frame-rate".into(),
        r.fps.to_string(),
        "--raw-rgba".into(),
    ];
    let bundle = r.source.is_bundle();
    match &r.sound {
        Sound::Silent(seconds) => args.extend([
            "--duration".into(),
            seconds.to_string(),
            "--no-audio".into(),
        ]),
        Sound::Wav(_, recipe, controls) => {
            args.push("--audio-reactive".into());
            wire::append_audio_effect_args(&mut args, *recipe, *controls, bundle);
            if let Some(clip) = clip {
                args.extend(["--duration".into(), clip.to_string()]);
            }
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

fn encoder_args(r: &Request, wav: Option<&Path>, temp: &Path, clip: Option<u16>) -> Vec<OsString> {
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
        args.extend(["-c:a", "aac", "-b:a", "320k"].map(OsString::from));
        if let Some(clip) = clip {
            args.extend(["-t".into(), clip.to_string().into()]);
        } else {
            args.push("-shortest".into());
        }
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

// The renderers treat an explicit duration as a new length, padding short
// WAVs with silence. Only pass a cap if it actually shortens the WAV. Read
// just the RIFF chunk headers from the same descriptor both children get;
// the renderer still validates and decodes the samples.
fn wav_clip(file: &File, seconds: u16, r: &Request, stop: &AtomicBool) -> io::Result<Option<u16>> {
    let invalid = || io::Error::other("Cannot read WAV length for the clip limit.");
    let le32 = |bytes: &[u8]| u64::from(u32::from_le_bytes(bytes.try_into().unwrap()));
    let mut header = [0; 12];
    file.read_exact_at(&mut header, 0)?;
    let end = le32(&header[4..8]) + 8;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" || end > file.metadata()?.len() {
        return Err(invalid());
    }
    let mut offset = 12;
    let mut bytes_per_second = None;
    let mut data_len = None;
    while offset + 8 <= end {
        check_stop(r, stop)?;
        let mut chunk = [0; 8];
        file.read_exact_at(&mut chunk, offset)?;
        let len = le32(&chunk[4..]);
        let body = offset + 8;
        offset = body + len + len % 2;
        if offset > end {
            return Err(invalid());
        }
        match &chunk[..4] {
            b"fmt " if len >= 16 => {
                let mut fmt = [0; 12];
                file.read_exact_at(&mut fmt, body)?;
                bytes_per_second = Some(le32(&fmt[8..]));
            }
            b"data" => data_len = Some(len),
            _ => (),
        }
        if let (Some(rate), Some(data)) = (bytes_per_second, data_len) {
            if rate == 0 || data == 0 {
                return Err(invalid());
            }
            return Ok((u64::from(seconds) * rate < data).then_some(seconds));
        }
    }
    Err(invalid())
}

fn open_background(path: &Path) -> io::Result<(File, &'static str)> {
    check_path_text(&path.to_string_lossy(), "Background image")?;
    let invalid =
        || io::Error::other("Choose a regular .png, .jpg, .jpeg or .webp background image.");
    let codec = if extension(path, "png") {
        "png"
    } else if extension(path, "jpg") || extension(path, "jpeg") {
        "mjpeg"
    } else if extension(path, "webp") {
        "webp"
    } else {
        return Err(invalid());
    };
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| stage("Cannot open background image", e))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(invalid());
    }
    if metadata.len() > 64 * 1024 * 1024 {
        return Err(io::Error::other("Background image exceeds 64 MiB."));
    }
    Ok((file, codec))
}

fn stage(what: &str, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {error}"))
}

fn command(bin: &Path, input: Option<&File>) -> Command {
    let mut cmd = Command::new(bin);
    native::headless(&mut cmd);
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    if let Some(file) = input {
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
    paperx: bool,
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
        // Stop the encoder before waiting: it may not be draining the pipe.
        if let Some(child) = &mut self.encoder {
            let _ = child.kill();
        }
        if let Some(child) = &mut self.renderer {
            // PaperX supervises Xvfb and the hack in their own process groups.
            // Let it reap them on SIGTERM (or on a closed stdout pipe).
            if !self.paperx || !native::wait_for_term(child, paperx::TERM_GRACE) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(child) = &mut self.encoder {
            let _ = child.wait();
        }
        if let Some(compositor) = self.compositor.take() {
            let _ = compositor.join();
        }
    }
}

fn dimensions(r: &Request) -> (usize, usize) {
    let (width, height) = r.size.split_once('x').expect("video preset WxH");
    (width.parse().unwrap(), height.parse().unwrap())
}

fn decode_background(
    ffmpeg: &Path,
    file: File,
    codec: &str,
    r: &Request,
    stop: &AtomicBool,
) -> io::Result<Vec<u8>> {
    let (w, h) = dimensions(r);
    // Restrict ffmpeg to the open image, with no sequence expansion or probing
    // of playlists/other formats. Decode one frame before starting playback.
    let child = command(ffmpeg, Some(&file))
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-max_alloc",
            "134217728",
            "-filter_threads",
            "2",
            "-protocol_whitelist",
            "file",
            "-f",
            "image2",
            "-pattern_type",
            "none",
            "-threads",
            "2",
            "-max_pixels",
            "67108864",
            "-c:v",
            codec,
            "-i",
        ])
        .arg(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .args([
            "-vf",
            &format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},format=rgba"),
            "-frames:v",
            "1",
            "-c:v",
            "rawvideo",
            "-threads:v",
            "1",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    // Reuse the same kill-and-reap guard, including on Cancel/Quit during decoding.
    let mut decode = Pipeline {
        encoder: Some(child),
        renderer: None,
        paperx: false,
        compositor: None,
    };
    let mut rgba = decode.encoder.as_mut().unwrap().stdout.take().unwrap();
    nonblocking(rgba.as_raw_fd())?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let check = || {
        check_stop(r, stop)?;
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Background image decoding timed out.",
            ));
        }
        Ok(())
    };
    let mut pixels = vec![0; w * h * 4 + 1];
    let mut count = 0;
    loop {
        check()?;
        match rgba.read(&mut pixels[count..]) {
            Ok(0) => break,
            Ok(n) => {
                count += n;
                if count == pixels.len() {
                    return Err(io::Error::other(
                        "Background decoder returned extra pixels.",
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e),
        }
    }
    while !decode.poll("background image")? {
        check()?;
        thread::sleep(Duration::from_millis(5));
    }
    if count != w * h * 4 {
        return Err(io::Error::other(
            "Background decoder did not return one complete image.",
        ));
    }
    pixels.truncate(count);
    // MP4 has no alpha. Flatten any transparent parts of the image onto black
    // once, here, rather than multiplying the same background on every frame.
    for p in pixels.chunks_exact_mut(4) {
        let alpha = u16::from(p[3]);
        for c in &mut p[..3] {
            *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
        }
        p[3] = 255;
    }
    Ok(pixels)
}

struct Compositor {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<io::Result<()>>,
}

impl Compositor {
    fn start(
        mut source: ChildStdout,
        mut dest: ChildStdin,
        r: &Request,
        background: Option<Vec<u8>>,
    ) -> io::Result<Self> {
        let (width, height) = dimensions(r);
        let animate = r.watermark;
        let fps = r.fps;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("video-compositor".into())
            .spawn(move || {
                let source_fd = source.as_raw_fd();
                let dest_fd = dest.as_raw_fd();
                nonblocking(source_fd)?;
                nonblocking(dest_fd)?;
                let mut watermark = animate.then(|| Watermark::new(width, height));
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
                    if let Some(background) = &background {
                        crate::watermark::composite_background(&mut frame, background);
                    }
                    if let Some(watermark) = &mut watermark {
                        watermark.composite(&mut frame, frame_idx, fps);
                    }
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
    // Reject bad image paths before creating export directories or staging
    // files. Pass this exact descriptor to the decoder, not the original path.
    let background = r.background.as_deref().map(open_background).transpose()?;
    let wav = match &r.sound {
        Sound::Wav(path, ..) => Some(open_wav(path)?),
        Sound::Silent(_) => None,
    };
    let clip = match (&wav, r.clip) {
        (Some(file), Some(seconds)) => wav_clip(file, seconds, r, stop)?,
        _ => None,
    };
    let wav_path = wav
        .as_ref()
        .map(|file| PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd())));
    let shader = r.source.staged_shader()?;
    let (renderer, label) = match &r.source {
        Source::Native { choice, bin, .. } => (bin.as_path(), choice.label()),
        _ => (renderer, "PaperToy"),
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
    let background = background
        .map(|(file, codec)| {
            decode_background(ffmpeg, file, codec, r, stop).map_err(|e| {
                if e.kind() == io::ErrorKind::Interrupted {
                    e
                } else {
                    stage("Cannot decode background image", e)
                }
            })
        })
        .transpose()?;
    check_stop(r, stop)?;

    // Declare the pipeline last so both children are reaped before temporary files are removed.
    let mut pipeline = Pipeline::default();
    pipeline.paperx = matches!(
        r.source,
        Source::Native {
            choice: Choice::PaperX,
            ..
        }
    );
    let mut child = command(renderer, wav.as_ref())
        .args(renderer_args(
            r,
            shader.as_ref().map(|f| f.path()),
            wav_path.as_deref(),
            clip,
        ))
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| stage(&format!("Cannot start {label}"), e))?;
    let frames = child.stdout.take().expect("piped stdout");
    pipeline.renderer = Some(child);
    check_stop(r, stop)?;
    let mut encoder = command(ffmpeg, wav.as_ref());
    encoder
        .args(encoder_args(r, wav_path.as_deref(), temp.path(), clip))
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
    if r.watermark || background.is_some() {
        let mut child = start_encoder(Stdio::piped())?;
        let input = child.stdin.take().expect("piped stdin");
        pipeline.encoder = Some(child);
        pipeline.compositor = Some(
            Compositor::start(frames, input, r, background)
                .map_err(|e| stage("Cannot start video compositor", e))?,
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

fn selected_scene(s: &Settings) -> Option<&crate::scenes::Scene> {
    s.scenes.get(s.video_export.scene.as_deref()?)
}

fn scene_engine(s: &Settings) -> Option<&Engine> {
    selected_scene(s)?.export_engine(s.video_export.monitor.as_deref())
}

fn target_choice(s: &Settings) -> Option<Choice> {
    Some(match s.video_export.target {
        Target::Draft => s.video_export.choice,
        Target::Community => Choice::Glsl,
        Target::Scene => match scene_engine(s)? {
            Engine::PaperToy { .. } => Choice::Glsl,
            Engine::Pipes { .. } => Choice::Pipes,
            Engine::Drop { .. } => Choice::Drop,
            Engine::PaperX { .. } => Choice::PaperX,
        },
    })
}

fn picker(
    s: &Settings,
    menu: Menu,
    key: &str,
    label: &str,
    current: Option<&str>,
    options: &[&str],
    choose: impl Fn(&mut Studio, &str) + Clone + 'static,
) -> Select {
    Select::new(key, options)
        .label(label)
        .placeholder(label)
        .current(current)
        .appearance(SelectAppearance::Field)
        .fill()
        .disabled(s.video_export.pending.is_some() || options.is_empty())
        .open(s.video_export.menu == Some(menu))
        .on_toggle(move |s: &mut Settings| {
            s.video_export.menu = (s.video_export.menu != Some(menu)).then_some(menu);
        })
        .on_close(|s: &mut Settings| s.video_export.menu = None)
        .on_choose(move |s: &mut Settings, v, _| {
            choose(&mut s.video_export, v);
            s.video_export.menu = None;
        })
}

pub(super) fn card(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    let studio = &s.video_export;
    let busy = studio.pending.is_some();
    let shader = s.available();
    let choices = Choice::choices(s);
    let labels: Vec<_> = choices.iter().map(|c| c.label()).collect();
    let size = PRESETS[studio.preset].1;
    let label = |value: &str| text(value).wrap().font(k.ty.ui).color(k.c.text_muted);
    let choice = target_choice(s);
    let selected_community =
        community::export_choices().find(|(id, _)| Some(*id) == studio.community.as_deref());
    let target = if studio.target == Target::Scene {
        selected_scene(s).map_or_else(
            || "Choose a saved scene to export without applying it.".into(),
            |scene| format!("Saved scene: {}", scene.name),
        )
    } else if studio.target == Target::Community {
        selected_community.map_or_else(
            || "Choose a Community shader.".into(),
            |(_, title)| format!("Selected Community shader: {title}"),
        )
    } else if studio.choice == Choice::Glsl {
        shader.and_then(|p| p.file_name()).map_or_else(
            || "No Local shader selected. Choose one in Wallpaper → Local.".into(),
            |name| format!("Selected Local shader: {}", name.to_string_lossy()),
        )
    } else if studio.choice == Choice::PaperX {
        format!("Selected XScreenSaver hack: {}", s.paperx_draft.hack())
    } else {
        format!("Selected source: {} wallpaper draft", studio.choice.label())
    };
    let community_name =
        selected_community.map(|(id, _)| format!("{id}.{}", community::extension(id)));
    let output_source = match (studio.target, choice) {
        (Target::Draft, Some(Choice::Glsl)) => shader.map(|p| p.as_path()),
        (Target::Scene, Some(Choice::Glsl)) => match scene_engine(s) {
            Some(Engine::PaperToy {
                content: PaperToyContent::Glsl { shader_path, .. },
                ..
            }) => Some(Path::new(shader_path)),
            Some(Engine::PaperToy {
                content: PaperToyContent::Bundle { origin, .. },
                ..
            }) => Some(Path::new(origin)),
            _ => None,
        },
        (Target::Community, _) => community_name.as_deref().map(Path::new),
        (_, other) => other.map(Choice::stem),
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
        const TARGETS: [Target; 3] = [Target::Draft, Target::Scene, Target::Community];
        let mut card = card.child(label("Export target")).child(
            SegmentedControl::new(
                &["Current draft", "Saved Scene", "Community shader"],
                TARGETS.iter().position(|&target| target == studio.target),
            )
            .label("Export target")
            .fit()
            .on_pick(|s: &mut Settings, i, _| {
                if s.video_export.pending.is_none() {
                    s.video_export.target = TARGETS[i];
                    s.video_export.menu = None;
                }
            })
            .build(k)
            .key("video-target"),
        );
        card = match studio.target {
            Target::Draft => card.child(
                SegmentedControl::new(&labels, choices.iter().position(|&c| c == studio.choice))
                    .label("Video source")
                    .fit()
                    .on_pick(move |s: &mut Settings, i, _| s.video_export.choice = choices[i])
                    .build(k)
                    .key("video-source"),
            ),
            Target::Scene => {
                let names: Vec<_> = s
                    .scenes
                    .entries()
                    .map(|(_, scene)| scene.name.as_str())
                    .collect();
                let ids: Vec<_> = s
                    .scenes
                    .entries()
                    .map(|(id, scene)| (id.clone(), scene.name.clone()))
                    .collect();
                let scene = selected_scene(s);
                let card = card.child(
                    picker(
                        s,
                        Menu::Scene,
                        "video-scene",
                        "Choose a saved scene",
                        scene.map(|x| x.name.as_str()),
                        &names,
                        move |studio, name| {
                            studio.scene = ids
                                .iter()
                                .find(|(_, n)| n == name)
                                .map(|(id, _)| id.clone());
                            studio.monitor = None;
                        },
                    )
                    .build(k, layer),
                );
                card.children(scene.and_then(|scene| match &scene.wallpaper {
                    WallpaperProfile::Independent { assignments, .. } if assignments.len() > 1 => {
                        let monitors: Vec<_> = assignments.keys().map(String::as_str).collect();
                        Some(
                            picker(
                                s,
                                Menu::Monitor,
                                "video-monitor",
                                "Choose a monitor assignment",
                                studio
                                    .monitor
                                    .as_deref()
                                    .filter(|name| assignments.contains_key(*name)),
                                &monitors,
                                |studio, name| studio.monitor = Some(name.into()),
                            )
                            .build(k, layer),
                        )
                    }
                    _ => None,
                }))
            }
            Target::Community => {
                let titles: Vec<_> = community::export_choices()
                    .map(|(_, title)| title)
                    .collect();
                card.child(
                    picker(
                        s,
                        Menu::Community,
                        "video-community",
                        "Choose a Community shader",
                        selected_community.map(|(_, title)| title),
                        &titles,
                        |studio, title| {
                            studio.community = community::export_choices()
                                .find(|(_, name)| *name == title)
                                .map(|(id, _)| id.into());
                        },
                    )
                    .build(k, layer),
                )
            }
        };
        let with_wav = choice.is_some() && choice != Some(Choice::PaperX);
        let wav = with_wav && !studio.wav.text.trim().is_empty();
        let glsl = choice == Some(Choice::Glsl);
        card.child(label(if choice == Some(Choice::PaperX) {
            "XScreenSaver renders offline and always exports silent video."
        } else {
            "Renders offline. Uses only the WAV you choose, never live desktop audio or a microphone."
        }))
        .children((choice == Some(Choice::PaperX)).then(|| Checkbox::new(studio.paperx_test_beat)
            .label("Simulate a PaperX beat for this export").disabled(busy)
            .on_toggle(|s: &mut Settings| s.video_export.paperx_test_beat = !s.video_export.paperx_test_beat)
            .build(k).key("video-paperx-test-beat")))
        .children(with_wav.then(|| TextInput::new(&studio.wav).label("WAV file path (optional)")
            .placeholder("Leave blank for a silent video").on_edit(|s: &mut Settings| &mut s.video_export.wav).build(k).key("video-wav")))
        .children(wav.then(|| rune::col().gap(8.)
            .child(label("Optional clip length (seconds)"))
            .child(TextInput::new(&studio.clip).label("Optional clip length (seconds)").placeholder("Blank uses full WAV")
                .on_edit(|s: &mut Settings| &mut s.video_export.clip).build(k).key("video-clip"))))
        .children((wav && glsl).then(|| wav_effects(s, k, layer)))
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
        .children(glsl.then(|| row().gap(8.).flex_wrap()
            .child(TextInput::new(&studio.background).label("Background image (optional)")
                .placeholder("Background image (optional)").disabled(busy)
                .on_edit(|s: &mut Settings| &mut s.video_export.background).build(k).key("video-background"))
            .child(Button::new("Browse for image…").variant(ButtonVariant::Neutral).disabled(busy)
                .on_press_tx(browse_background).build(k).key("video-background-browse").press_on_return())))
        .children((choice.is_some() && !wav).then(|| TextInput::new(&studio.duration)
            .label("Silent duration in seconds (1–600)").width(Some(120.))
            .on_edit(|s: &mut Settings| &mut s.video_export.duration).build(k).key("video-duration")))
        .child(TextInput::new(&studio.output).label("Output MP4 path")
            .placeholder(output_hint.as_deref().unwrap_or("Enter an absolute .mp4 path"))
            .on_edit(|s: &mut Settings| &mut s.video_export.output).build(k).key("video-output"))
        .child(label("Leave the output blank to save under your profile’s exports folder. An existing MP4 is replaced only after a successful export."))
        .child(row().gap(8.).flex_wrap().child(Button::new("Export MP4")
            .variant(ButtonVariant::Contrast).disabled(busy || output_source.is_none() || studio.sender.is_none())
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

fn wav_effects(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    const INHERIT: &str = "Inherit audio settings";
    let studio = &s.video_export;
    let label = |value: &str| text(value).wrap().font(k.ty.ui).color(k.c.text_muted);
    let recipes: Vec<_> = std::iter::once(INHERIT)
        .chain(RECIPES.map(|(label, _)| label))
        .collect();
    let styles: Vec<_> = std::iter::once(INHERIT)
        .chain(VISUAL_STYLES.map(|(label, _)| label))
        .collect();
    let recipe = RECIPES
        .iter()
        .find(|(_, v)| Some(*v) == studio.recipe)
        .map_or(INHERIT, |(label, _)| *label);
    let visual = VISUAL_STYLES
        .iter()
        .find(|(_, v)| Some(*v) == studio.visual)
        .map_or(INHERIT, |(label, _)| *label);
    rune::col().gap(8.)
        .child(label("WAV beat recipe (export only)"))
        .child(picker(s, Menu::Recipe, "video-recipe", "WAV beat recipe", Some(recipe), &recipes, |studio, name| {
            studio.recipe = RECIPES.into_iter().find(|(label, _)| *label == name).map(|(_, value)| value);
        }).build(k, layer))
        .child(label("WAV visual style (export only)"))
        .child(picker(s, Menu::Visual, "video-visual", "WAV visual style", Some(visual), &styles, |studio, name| {
            studio.visual = VISUAL_STYLES.into_iter().find(|(label, _)| *label == name).map(|(_, value)| value);
        }).build(k, layer))
        .child(label("Pick an effect here even when wallpaper Audio Source is Off. Studio does not change your wallpaper settings."))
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
            clip: None,
            brightness: 87,
            watermark: false,
            background: None,
            dest: dir.join("movie.mp4"),
            default_dest: false,
            cancelled: Arc::default(),
        }
    }

    #[test]
    fn explicit_wav_limit_does_not_pad_a_shorter_input() {
        let dir = tempfile::tempdir().unwrap();
        let r = fixture(dir.path());
        let mut file = tempfile::tempfile().unwrap();
        // Two seconds of PCM16 with odd-sized padded metadata before fmt.
        let mut riff = b"WAVEJUNK\x03\0\0\0odd\0fmt \x10\0\0\0\x01\0\x01\0".to_vec();
        riff.extend(8000_u32.to_le_bytes());
        riff.extend(16000_u32.to_le_bytes());
        riff.extend([2, 0, 16, 0]);
        riff.extend(b"data");
        riff.extend(32000_u32.to_le_bytes());
        riff.resize(riff.len() + 32000, 0);
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(riff.len() as u32).to_le_bytes()).unwrap();
        file.write_all(&riff).unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(wav_clip(&file, 1, &r, &stop).unwrap(), Some(1));
        assert_eq!(wav_clip(&file, 2, &r, &stop).unwrap(), None);
        assert_eq!(wav_clip(&file, 10, &r, &stop).unwrap(), None);
        stop.store(true, Ordering::Release);
        assert_eq!(
            wav_clip(&file, 1, &r, &stop).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn studio_uses_saved_source_and_explicit_effects_without_current_audio_or_library() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings {
            profile_dir: dir.path().into(),
            ..Settings::default()
        };
        let mut profile = crate::scenes::tests::shader();
        let missing = dir.path().join("missing.glsl");
        let Engine::PaperToy {
            content:
                PaperToyContent::Glsl {
                    shader_path,
                    shader_source,
                },
            brightness,
            ..
        } = &mut profile.engine
        else {
            unreachable!()
        };
        *shader_path = missing.display().to_string();
        *brightness = 67;
        let shader_source = shader_source.clone();
        s.scenes
            .insert("Offline", profile.into(), |_| Ok(()))
            .unwrap();
        let studio = &mut s.video_export;
        studio.target = Target::Scene;
        studio.scene = Some("offline".into());
        studio.wav = TextEdit::new("/fixture.wav");
        studio.clip = TextEdit::new("15");
        studio.recipe = Some(AudioRecipe::KaleidoPulse);
        studio.visual = Some(AudioVisualStyle::Aurora);
        let r = request(&s).unwrap();
        assert!(!missing.exists());
        assert_eq!(r.brightness, 67);
        assert_eq!(r.clip, Some(15));
        assert_eq!(s.audio, AudioMode::Off);
        let staged = r.source.staged_shader().unwrap().unwrap();
        assert_eq!(fs::read_to_string(staged.path()).unwrap(), shader_source);
        let wav = Path::new("/proc/self/fd/7");
        let args = renderer_args(&r, Some(staged.path()), Some(wav), r.clip);
        for (flag, value) in [
            ("--audio-recipe", "kaleido-pulse"),
            ("--audio-visual-style", "aurora"),
            ("--duration", "15"),
        ] {
            assert!(args.windows(2).any(|pair| pair == [flag, value]));
        }
        assert!(!args.iter().any(|arg| {
            ["--beat-clock", "--output", "--status-fd"]
                .iter()
                .any(|flag| arg == flag)
        }));
        assert!(
            encoder_args(&r, Some(wav), &r.dest, r.clip)
                .windows(2)
                .any(|pair| pair == ["-t", "15"])
        );
    }

    #[test]
    fn paperx_export_uses_the_selected_hack_and_only_studio_timing() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings {
            profile_dir: dir.path().into(),
            ..Settings::default()
        };
        s.video_export.choice = Choice::PaperX;
        assert!(!Choice::choices(&s).contains(&Choice::PaperX));
        assert!(request(&s).err().unwrap().contains("unavailable"));
        s.paperx_renderer = Some(dir.path().join("paperx"));
        assert!(Choice::choices(&s).contains(&Choice::PaperX));
        s.paperx_draft = crate::settings::PaperXDraft::new(
            papertoy_profile_store::PaperXSettings {
                hack: "abstractile".into(),
                fps: 24,
                ..Default::default()
            },
            papertoy_profile_store::DisplayTarget::Named("DP-1".into()),
        );
        // Paths left in the other source's draft must not affect PaperX.
        s.video_export.wav = TextEdit::new("stale\n.wav");
        s.video_export.background = TextEdit::new("stale\n.png");
        s.video_export.duration = TextEdit::new("3");
        s.video_export.rate = 1;
        s.video_export.preset = 1;
        s.video_export.watermark = true;
        let r = request(&s).unwrap();
        assert!(matches!(r.sound, Sound::Silent(3)) && r.background.is_none() && r.watermark);
        assert_eq!(
            r.dest,
            dir.path().join("exports/xscreensaver-1080x1920.mp4")
        );
        assert_eq!(
            renderer_args(&r, None, None, None),
            [
                "--render-frames",
                "1080x1920",
                "--fps",
                "60",
                "--raw-rgba",
                "--duration",
                "3",
                "--hack",
                "abstractile",
            ]
        );
        let args = encoder_args(&r, None, &r.dest, None);
        assert!(!args.iter().any(|arg| arg == "aac" || arg == "-shortest"));
        s.paperx_draft = crate::settings::PaperXDraft::new(
            papertoy_profile_store::PaperXSettings {
                audio_mode: AudioMode::Microphone,
                beat_pulse: 0.5,
                vignette: 0.25,
                ..Default::default()
            },
            papertoy_profile_store::DisplayTarget::All,
        );
        s.video_export.paperx_test_beat = true;
        let offline = request(&s).unwrap();
        let args = renderer_args(&offline, None, None, None);
        assert!(args.ends_with(&[
            "--beat-pulse".into(),
            "0.5".into(),
            "--vignette".into(),
            "0.25".into(),
            "--test-beat".into()
        ]));
        assert!(
            !args
                .iter()
                .any(|arg| arg == "--audio" || arg == "--beat-clock")
        );
        s.video_export.duration = TextEdit::new("601");
        assert!(request(&s).err().unwrap().contains("duration"));
        assert!(paperx::export_style("--bad hack").is_err());
    }

    #[test]
    fn offline_commands_only_take_wav_or_duration_and_forward_effects() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = fixture(dir.path());
        let shader = Path::new("/shader with spaces.glsl");
        let tmp = Path::new("/path/.temp.mp4");
        assert_eq!(
            renderer_args(&r, Some(shader), None, None),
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
            encoder_args(&r, None, tmp, None),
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
            renderer_args(&r, Some(shader), Some(wav), None),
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
            encoder_args(&r, Some(wav), tmp, None),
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
            |s, _| card(s, crate::appearance::kit(true, false), &mut Vec::new()),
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
            let args = renderer_args(&req, None, Some(wav), None);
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
                renderer_args(&req, None, None, None)[..7],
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
    fn background_rejects_controls_and_non_regular_files_before_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let directory = root.join("folder.png");
        fs::create_dir(&directory).unwrap();
        let fifo = root.join("blocked.jpg");
        let name = CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let device = root.join("device.webp");
        symlink("/dev/null", &device).unwrap();
        let regular = root.join("normal.JPEG");
        fs::write(&regular, b"ordinary file").unwrap();
        let (mut opened, codec) = open_background(&regular).unwrap();
        assert_eq!(codec, "mjpeg");
        fs::rename(&regular, root.join("old.jpeg")).unwrap();
        fs::write(&regular, b"replacement").unwrap();
        let mut original = String::new();
        opened.read_to_string(&mut original).unwrap();
        assert_eq!(original, "ordinary file");
        let invalid = [
            directory,
            fifo,
            device,
            root.join("missing.png"),
            root.join("bad\n.png"),
            root.join("unsupported.gif"),
        ];
        let spawn = mock(root, "never-start", "(root / 'started').touch()");
        let mut r = fixture(root);
        for path in invalid {
            assert!(open_background(&path).is_err(), "accepted {path:?}");
            r.background = Some(path);
            assert!(run(&spawn, &spawn, &r, &AtomicBool::new(false)).is_err());
            assert!(!root.join("started").exists());
            no_temp(root);
        }
        let mut s = Settings::default();
        s.video_export.background = TextEdit::new("\tfoo.png");
        assert!(
            request(&s)
                .err()
                .unwrap()
                .contains("must not contain control characters")
        );
    }

    #[test]
    fn background_symlink_to_valid_png_is_rejected_before_any_staging_or_spawn() {
        use std::os::fd::FromRawFd;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let image = root.join("valid.png");
        let bytes = include_bytes!("art/papertoy-tray.png");
        assert!(rune::image::png_rgba8(bytes).is_ok());
        fs::write(&image, bytes).unwrap();
        assert!(open_background(&image).is_ok());
        let link = root.join("background.png");
        symlink(&image, &link).unwrap();
        let tool = mock(root, "never-start", "(root / 'started').touch()");
        let mut r = fixture(root);
        r.background = Some(link);
        fs::write(&r.dest, b"previous movie").unwrap();
        let inode = fs::metadata(&r.dest).unwrap().ino();

        // Watch for even a transient MP4 staging file, not just leftovers.
        let directory = CString::new(root.as_os_str().as_encoded_bytes()).unwrap();
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0, "{}", io::Error::last_os_error());
        let mut watch = unsafe { File::from_raw_fd(fd) };
        assert!(
            unsafe {
                libc::inotify_add_watch(fd, directory.as_ptr(), libc::IN_CREATE | libc::IN_MOVED_TO)
            } >= 0
        );

        let error = run(&tool, &tool, &r, &AtomicBool::new(false)).unwrap_err();
        assert!(error.to_string().contains("Cannot open background image"));
        assert!(!root.join("started").exists());
        assert_eq!(
            watch.read(&mut [0; 4096]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        no_temp(root);
        assert_eq!(fs::metadata(&r.dest).unwrap().ino(), inode);
        assert_eq!(fs::read(&r.dest).unwrap(), b"previous movie");
    }

    #[test]
    fn background_decoder_and_composited_pipeline_are_reaped_on_cancel_and_quit() {
        for (decoding, quit, watermark) in [
            (true, false, false),
            (true, true, true),
            (false, false, true),
            (false, true, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut r = fixture(root);
            r.size = "320x240";
            r.watermark = watermark;
            let image = root.join("background.png");
            fs::write(&image, b"fixture").unwrap();
            r.background = Some(image);
            fs::write(&r.dest, b"existing movie").unwrap();
            let dest = r.dest.clone();
            let renderer = mock(
                root,
                "renderer",
                "(root / 'renderer-pid').write_text(str(os.getpid()))\nwhile True: time.sleep(1)",
            );
            let decoder = if decoding {
                "(root / 'decoder-pid').write_text(str(os.getpid()))\n    while True: time.sleep(1)"
            } else {
                "sys.stdout.buffer.write(bytes([32, 64, 128, 255]) * (320 * 240))\n    sys.exit(0)"
            };
            let encoder = mock(
                root,
                "ffmpeg",
                &format!(
                    "if '-pattern_type' in sys.argv:\n    {decoder}\n(root / 'encoder-pid').write_text(str(os.getpid()))\nwhile True: time.sleep(1)"
                ),
            );
            let mut s = Settings::default();
            s.video_export.pending = Some(r.cancelled.clone());
            let (live, done) = std::sync::mpsc::channel();
            s.quit_workers = Some(done);
            let stop = s.stop.clone();
            let worker = thread::spawn(move || {
                let _live = live;
                run(&renderer, &encoder, &r, &stop)
            });
            let pids = if decoding {
                vec![ready(&root.join("decoder-pid"))]
            } else {
                vec![
                    ready(&root.join("renderer-pid")),
                    ready(&root.join("encoder-pid")),
                ]
            };
            if quit {
                crate::quit(&mut s);
            } else {
                s.video_export.cancel();
            }
            assert_eq!(
                worker.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            assert!(
                pids.iter()
                    .all(|pid| !Path::new("/proc").join(pid).exists())
            );
            if decoding {
                assert!(!root.join("renderer-pid").exists());
            }
            assert_eq!(fs::read(dest).unwrap(), b"existing movie");
            no_temp(root);
        }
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
    fn paperx_cancel_and_quit_allow_the_supervisor_to_reap_its_child() {
        for quit in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let renderer = mock(
                root,
                "paperx",
                r#"
import subprocess
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
def cleanup(*args):
    time.sleep(2.05)
    child.terminate()
    child.wait()
    (root / 'reaped').touch()
    sys.exit(0)
signal.signal(signal.SIGTERM, cleanup)
(root / 'hack-pid').write_text(str(child.pid))
(root / 'paperx-pid').write_text(str(os.getpid()))
while True: signal.pause()
"#,
            );
            let encoder = mock(
                root,
                "encoder",
                "pathlib.Path(sys.argv[-1]).write_bytes(b'partial')\n(root / 'encoder-pid').write_text(str(os.getpid()))\nwhile True: signal.pause()",
            );
            let mut r = fixture(root);
            r.source = Source::Native {
                choice: Choice::PaperX,
                bin: renderer.clone(),
                style: vec!["--hack".into(), "abstractile".into()],
            };
            r.watermark = quit;
            fs::write(&r.dest, b"existing movie").unwrap();
            let dest = r.dest.clone();
            let mut s = Settings {
                paperx_renderer: Some(renderer.clone()),
                ..Settings::default()
            };
            s.video_export.pending = Some(r.cancelled.clone());
            let (alive, done) = std::sync::mpsc::channel();
            s.quit_workers = Some(done);
            let stop = s.stop.clone();
            let worker = thread::spawn(move || {
                let _alive = alive;
                run(&renderer, &encoder, &r, &stop)
            });
            let pids =
                ["paperx-pid", "hack-pid", "encoder-pid"].map(|name| ready(&root.join(name)));
            if quit {
                crate::quit(&mut s);
                assert!(
                    root.join("reaped").exists(),
                    "Quit returned before the supervisor could reap its child"
                );
            } else {
                s.video_export.cancel();
            }
            assert_eq!(
                worker.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            assert!(
                root.join("reaped").exists(),
                "renderer was killed without its shutdown grace"
            );
            assert!(
                pids.iter()
                    .all(|pid| !Path::new("/proc").join(pid).exists())
            );
            assert_eq!(fs::read(dest).unwrap(), b"existing movie");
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
