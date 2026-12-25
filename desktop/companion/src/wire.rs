//! Private v1/v2 control pipes, owned solely by the transaction worker. See tests/managed-apply.py.
use papertoy_profile_store::{
    self as store, AudioMode, ConfirmedProfile, DisplayTarget, PaperToyContent, RenderPreferences,
};
use std::cell::OnceCell;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(8);
const METER_TIMEOUT: Duration = Duration::from_millis(100);
pub const METER_NAMESPACE: u64 = 1 << 63;
const LOG_BYTES: usize = 4096;
pub const READY: u8 = 0x80;
pub const READY_PARAMS: u8 = 0x84;
pub const PARAMS_PREPARED: u8 = 0x85;
pub const READY_PARAMS_METER: u8 = 0x86;
const METER_ACK: u8 = 0x87;
const METER_DATA: u8 = 0x88;
const METER_UNAVAILABLE: u8 = 0x89;
pub const READY_CAPS: u8 = 0x8a;
const CLOCK_STATUS: u8 = 0x8b;

pub fn is_ready(op: u8) -> bool {
    matches!(op, READY | READY_PARAMS | READY_PARAMS_METER | READY_CAPS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockState {
    Unavailable,
    Delayed,
    Waiting,
    Locked { bpm_centi: u32, playing: bool },
    Expired,
}

impl ClockState {
    fn decode(bytes: [u8; 17], port: u16, previous: Self) -> io::Result<Self> {
        let returned_port = u16::from_le_bytes(bytes[15..17].try_into().unwrap());
        let bpm_centi = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
        let phase = u16::from_le_bytes(bytes[13..15].try_into().unwrap());
        let state = match bytes[0] {
            1 if bytes[1..15] == [0; 14] => match previous {
                Self::Locked { .. } | Self::Expired => Self::Expired,
                _ => Self::Waiting,
            },
            3 | 7 if (2000..=30000).contains(&bpm_centi) && phase < 1000 => Self::Locked {
                bpm_centi,
                playing: bytes[0] == 7,
            },
            _ => return Err(io::Error::other("invalid beat clock telemetry")),
        };
        if returned_port != port {
            return Err(io::Error::other("beat clock telemetry has the wrong port"));
        }
        Ok(state)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MeterOp {
    Enable = 0x06,
    Sample = 0x07,
    Disable = 0x08,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MeterReply {
    Ack,
    Data([u8; 8]),
    Unavailable,
    OutputLost,
}

#[derive(PartialEq, Eq)]
enum ClockDrain {
    Idle,
    Pending,
    OutputLost,
}

struct PendingClock {
    id: u64,
    since: Instant,
    bytes: [u8; 33],
    read: usize,
}
pub const OP_SET_PARAMS: u8 = 0x04;
pub const OP_APPLY_WITH_PARAMS: u8 = 0x05;
pub const INVALID_PARAMS: u8 = 0x97;
pub const PARAM_RESOURCE_LIMIT: u8 = 0x98;
pub const SWAPPED: u8 = 0x81;
pub const FINALIZED: u8 = 0x82;
pub const ROLLED_BACK: u8 = 0x83;
pub const WAITING: u8 = 0x95;
pub const RESOURCE_LIMIT: u8 = 0x96;
pub const LIMIT_HINT: &str =
    "PaperToy ran out of rendering resources. Lower the render scale and try again.";
// Internal sentinel only. PT1 uses 0x96 for loss, PT2 uses 0x95.
pub const OUTPUT_LOST: u8 = 0xff;
fn loss(version: u8) -> u8 {
    if version == 2 { WAITING } else { 0x96 }
}

pub fn encode_render_params(
    brightness: u8,
    recipe: store::AudioRecipe,
    controls: store::AudioControls,
) -> [u8; 12] {
    let style = controls.visual_style.wire_id();
    let effect = recipe.wire_id();
    let flags = u8::from(controls.time_reactive) | (u8::from(controls.visual_reactive) << 1);
    let [t0, t1] = controls.time_strength_percent.to_be_bytes();
    let [v0, v1] = controls.visual_strength_percent.to_be_bytes();
    [
        1,
        brightness,
        flags,
        style,
        effect,
        controls.recipe_strength_percent,
        t0,
        t1,
        v0,
        v1,
        0,
        0,
    ]
}

pub fn valid_output(s: &str) -> bool {
    store::valid_output(s)
}
fn display_args(output: &DisplayTarget, render: RenderPreferences) -> io::Result<Vec<String>> {
    render.validate().map_err(io::Error::other)?;
    let mut args = match output {
        DisplayTarget::Named(name) if valid_output(name) => vec!["--output".into(), name.clone()],
        DisplayTarget::Named(_) => {
            return Err(io::Error::other("Expected one literal output name."));
        }
        DisplayTarget::All => vec!["--all-displays".into()],
    };
    args.extend(render_args(render));
    Ok(args)
}

fn factor(percent: u8) -> String {
    (f64::from(percent) / 100.0).to_string()
}

pub fn render_args(render: RenderPreferences) -> Vec<String> {
    let mut args = Vec::new();
    if let Some([w, h]) = render.resolution {
        args.extend(["--resolution".into(), format!("{w}x{h}")]);
    } else if let Some(percent) = render.render_scale_percent.filter(|&p| p != 100) {
        args.extend(["--render-scale".into(), factor(percent)]);
    }
    if let Some(fps) = render.fps_cap {
        args.extend(["--frame-rate".into(), fps.to_string()]);
    }
    args
}

fn managed_args(
    output: &DisplayTarget,
    render: RenderPreferences,
    overrides: &papertoy_profile_store::OutputOverrides,
) -> io::Result<Vec<String>> {
    let mut args = display_args(output, render)?;
    if *output == DisplayTarget::All {
        for (name, prefs) in overrides {
            if *prefs == RenderPreferences::default() {
                continue;
            }
            prefs.validate_override(name).map_err(io::Error::other)?;
            // Here an empty size inherits the global size, so native needs an explicit 1.
            let size = match (prefs.resolution, prefs.render_scale_percent) {
                (Some([w, h]), _) => format!("{w}x{h}"),
                (_, Some(percent)) => format!("render-scale={}", factor(percent)),
                _ => String::new(),
            };
            let cap = prefs.fps_cap.map_or_else(String::new, |f| f.to_string());
            args.extend(["--render-override".into(), format!("{size}:{cap}:{name}")]);
        }
    }
    Ok(args)
}
fn nonblocking(fd: i32) -> io::Result<()> {
    // SAFETY: the caller owns the live pipe fd throughout both calls.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags == -1 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
fn transfer(
    deadline: Instant,
    stop: &AtomicBool,
    quiet_current: &mut dyn FnMut() -> io::Result<()>,
    n: usize,
    pipe: (libc::c_int, libc::c_short),
    mut step: impl FnMut(usize) -> io::Result<usize>,
) -> io::Result<()> {
    let mut done = 0;
    while done < n {
        quiet_current()?;
        if stop.load(Ordering::Acquire) {
            return Err(io::Error::other("quitting"));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "renderer request timed out",
            ));
        }
        match step(done) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "renderer closed control pipe",
                ));
            }
            Ok(m) => done += m,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                // A bundle can span thousands of pipe windows. Wake as soon
                // as the peer drains one, without delaying Quiet or shutdown.
                let mut fd = libc::pollfd {
                    fd: pipe.0,
                    events: pipe.1,
                    revents: 0,
                };
                // SAFETY: one initialized entry for the duration of poll.
                if unsafe { libc::poll(&mut fd, 1, 5) } < 0 {
                    let e = io::Error::last_os_error();
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn header(version: u8, op: u8, id: u64, len: u32) -> [u8; 16] {
    let mut h = *b"PT\x01\0\0\0\0\0\0\0\0\0\0\0\0\0";
    h[2] = version;
    h[3] = op;
    h[4..12].copy_from_slice(&id.to_be_bytes());
    h[12..].copy_from_slice(&len.to_be_bytes());
    h
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentId {
    Glsl(blake3::Hash),
    Bundle(store::BundleRef),
}

impl ContentId {
    pub(super) fn of(content: &PaperToyContent) -> Self {
        match content {
            PaperToyContent::Glsl { shader_source, .. } => {
                Self::Glsl(blake3::hash(shader_source.as_bytes()))
            }
            PaperToyContent::Bundle { snapshot, .. } => Self::Bundle(snapshot.clone()),
        }
    }
}

/// Native wallpapers use the status pipe instead of a managed PaperToy socket.
pub enum OwnedRenderer {
    PaperToy(Renderer),
    Pipes(crate::pipes::PipesRenderer),
    Drop(crate::drop::DropRenderer),
    PaperX(crate::paperx::PaperXRenderer),
}
impl OwnedRenderer {
    pub fn papertoy(&self) -> Option<&Renderer> {
        match self {
            Self::PaperToy(r) => Some(r),
            Self::Pipes(_) | Self::Drop(_) | Self::PaperX(_) => None,
        }
    }
    pub fn papertoy_mut(&mut self) -> Option<&mut Renderer> {
        match self {
            Self::PaperToy(r) => Some(r),
            Self::Pipes(_) | Self::Drop(_) | Self::PaperX(_) => None,
        }
    }
    pub fn audio(&self) -> Option<store::AudioMode> {
        match self {
            Self::PaperToy(r) => Some(r.audio),
            Self::Pipes(r) => Some(r.1),
            Self::Drop(r) => Some(r.audio),
            Self::PaperX(_) => Some(store::AudioMode::Off),
        }
    }
    pub fn output(&self) -> &DisplayTarget {
        match self {
            Self::PaperToy(r) => &r.output,
            Self::Pipes(r) => r.output(),
            Self::Drop(r) => &r.native.output,
            Self::PaperX(r) => &r.native.output,
        }
    }
    pub fn poll_output_lost(
        &mut self,
        guard: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<bool> {
        match self {
            Self::PaperToy(r) => r.poll_output_lost(guard),
            Self::Pipes(r) => Ok(r.event()? == Some(crate::native::Status::WaitingForOutput)),
            Self::Drop(r) => Ok(r.native.event()? == Some(crate::native::Status::WaitingForOutput)),
            Self::PaperX(r) => {
                Ok(r.native.event()? == Some(crate::native::Status::WaitingForOutput))
            }
        }
    }
}

pub struct Renderer {
    pub supports_params: bool,
    pub supports_meter: bool,
    pub supports_clock: bool,
    clock_state: ClockState,
    pending_clock: Option<PendingClock>,
    meter_identity: u64,
    meter_id: u64,
    meter_broken: bool,
    pub content_id: ContentId,
    pub version: u8,
    pub brightness: u8,
    pub output: DisplayTarget,
    pub render: RenderPreferences,
    pub overrides: papertoy_profile_store::OutputOverrides,
    pub audio: AudioMode,
    pub audio_app: Option<String>,
    pub recipe: papertoy_profile_store::AudioRecipe,
    pub audio_controls: papertoy_profile_store::AudioControls,
    pub beat_clock: papertoy_profile_store::BeatClockSettings,
    child: Child,
    tx: Option<ChildStdin>,
    rx: ChildStdout,
    log: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
}
fn strength(percent: u16) -> String {
    format!("{}.{:02}", percent / 100, percent % 100)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}

pub(super) fn read_snapshot(dir: &Path, snapshot: &store::BundleRef) -> Result<Vec<u8>, String> {
    let bytes=store::snapshots::load_bundle(dir,snapshot).map_err(|e|{
        format!("Cannot restore bundle snapshot: {e}. Restore the original snapshot or apply a new wallpaper.")
    })?;
    crate::bundle::decode(&bytes).map_err(|e| format!("{e}. Apply a new wallpaper."))?;
    Ok(bytes)
}
pub(super) const UNSUPPORTED: &str = "Expected a PaperToy shader or bundle.";
pub(super) struct Shader<'a> {
    pub audio_app: Option<&'a str>,
    pub content: &'a PaperToyContent,
    pub shader_path: &'a str,
    pub audio: AudioMode,
    pub recipe: store::AudioRecipe,
    pub audio_controls: store::AudioControls,
    pub beat_clock: store::BeatClockSettings,
    pub brightness: u8,
}
impl<'a> Shader<'a> {
    pub fn content_id(&self) -> ContentId {
        ContentId::of(self.content)
    }
    pub fn version(&self) -> u8 {
        match self.content {
            PaperToyContent::Glsl { .. } => 1,
            PaperToyContent::Bundle { .. } => 2,
        }
    }
    pub fn payload(&self, dir: &Path) -> Result<std::borrow::Cow<'a, [u8]>, String> {
        match self.content {
            PaperToyContent::Glsl { shader_source, .. } => Ok(shader_source.as_bytes().into()),
            PaperToyContent::Bundle { snapshot, .. } => {
                read_snapshot(dir, snapshot).map(Into::into)
            }
        }
    }
}
pub(super) fn shader(profile: &ConfirmedProfile) -> Result<Shader<'_>, &'static str> {
    let store::Engine::PaperToy {
        content,
        brightness,
        audio,
    } = &profile.engine
    else {
        return Err(UNSUPPORTED);
    };
    let shader_path = match content {
        PaperToyContent::Glsl { shader_path, .. } => shader_path,
        PaperToyContent::Bundle { origin, .. } => origin,
    };
    // Older bundle profiles may still have the GLSL-only override set.
    let mut audio_controls = audio.controls;
    if matches!(content, PaperToyContent::Bundle { .. }) || audio.mode == AudioMode::Off {
        audio_controls.bind_audio_channel0 = false;
    }
    Ok(Shader {
        content,
        shader_path,
        audio: audio.mode,
        audio_app: audio.audio_app.as_deref(),
        recipe: audio.recipe,
        audio_controls,
        beat_clock: audio.beat_clock,
        brightness: *brightness,
    })
}

pub(super) fn launch_args(source: &ConfirmedProfile) -> io::Result<Vec<String>> {
    let shader = shader(source).map_err(io::Error::other)?;
    let mut args = managed_args(&source.selected_output, source.render, &source.overrides)?;
    store::validate_audio_app(shader.audio, shader.audio_app).map_err(io::Error::other)?;
    let audio: &[&str] = match shader.audio {
        AudioMode::Off => &["--no-audio"],
        AudioMode::SystemPlayback => match shader.audio_app {
            Some(name) => &[
                "--audio-reactive",
                "--audio-capture",
                "desktop",
                "--audio-app",
                name,
            ],
            None => &["--audio-reactive"],
        },
        AudioMode::Microphone => &["--audio-reactive", "--audio-capture", "source"],
        AudioMode::SystemAndMicrophone => &["--audio-reactive", "--audio-capture", "both"],
    };
    let at = match source.selected_output {
        DisplayTarget::Named(_) => 0,
        DisplayTarget::All => args.len(),
    };
    args.splice(at..at, audio.iter().copied().map(String::from));
    if let Some(port) = shader.beat_clock.active_port() {
        args.extend(["--beat-clock".into(), port.to_string()]);
    }
    if shader.audio != AudioMode::Off || shader.beat_clock.enabled {
        append_audio_effect_args(
            &mut args,
            shader.recipe,
            shader.audio_controls,
            shader.version() == 2,
        );
    }
    Ok(args)
}

/// Shared effect and channel flags, deliberately separate from live capture flags.
pub(super) fn append_audio_effect_args(
    args: &mut Vec<String>,
    recipe: store::AudioRecipe,
    c: store::AudioControls,
    bundle: bool,
) {
    use store::{AudioRecipe, AudioVisualStyle};
    if c.time_reactive {
        args.extend([
            "--audio-time-reactive".into(),
            "--audio-time-strength".into(),
            strength(c.time_strength_percent),
        ]);
    }
    if c.visual_reactive {
        args.extend([
            "--audio-visual-reactive".into(),
            "--audio-visual-strength".into(),
            strength(c.visual_strength_percent),
        ]);
        let style = match c.visual_style {
            AudioVisualStyle::Blend => None,
            AudioVisualStyle::Pulse => Some("pulse"),
            AudioVisualStyle::Drift => Some("drift"),
            AudioVisualStyle::Strobe => Some("strobe"),
            AudioVisualStyle::Heat => Some("heat"),
            AudioVisualStyle::Aurora => Some("aurora"),
            AudioVisualStyle::Liquid => Some("liquid"),
            AudioVisualStyle::Prism => Some("prism"),
            AudioVisualStyle::Vortex => Some("vortex"),
        };
        if let Some(style) = style {
            args.extend(["--audio-visual-style".into(), style.into()]);
        }
    }
    let recipe_id = match recipe {
        AudioRecipe::ShaderOnly => None,
        AudioRecipe::SoftGlow => Some("soft-glow"),
        AudioRecipe::PulseZoom => Some("pulse-zoom"),
        AudioRecipe::HeatShift => Some("heat-shift"),
        AudioRecipe::ImpactFlash => Some("impact-flash"),
        AudioRecipe::ShockRing => Some("shock-ring"),
        AudioRecipe::PrismBloom => Some("prism-bloom"),
        AudioRecipe::BassRipple => Some("bass-ripple"),
        AudioRecipe::KaleidoPulse => Some("kaleido-pulse"),
        AudioRecipe::FilmGrain => Some("film-grain"),
        AudioRecipe::RadialBlur => Some("radial-blur"),
        AudioRecipe::VignettePulse => Some("vignette-pulse"),
        AudioRecipe::ScanlineSync => Some("scanline-sync"),
        AudioRecipe::ChromaSplit => Some("chroma-split"),
        AudioRecipe::ZoomTwist => Some("zoom-twist"),
        AudioRecipe::VelvetPulse => Some("velvet-pulse"),
        AudioRecipe::HorizonSway => Some("horizon-sway"),
    };
    if let Some(recipe_id) = recipe_id {
        args.extend(["--audio-recipe".into(), recipe_id.into()]);
        // PaperToy's Soft Glow default is 0.70; the other defaults vary.
        if recipe != AudioRecipe::SoftGlow || c.recipe_strength_percent != 70 {
            args.extend([
                "--audio-recipe-strength".into(),
                strength(c.recipe_strength_percent.into()),
            ]);
        }
    }
    if c.bind_audio_channel0 && !bundle {
        args.extend(["--channel".into(), "0=audio".into()]);
    }
}

pub(super) struct PreparedStart {
    args: Vec<String>,
    file: tempfile::NamedTempFile,
}

/// Owned by the controller for its one selected PaperToy binary. Probe lazily
/// so merely opening Settings or using another engine never runs PaperToy.
pub(super) struct WallpaperFeed {
    dir: PathBuf,
    supported: OnceCell<bool>,
}

impl WallpaperFeed {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            supported: OnceCell::new(),
        }
    }

    fn enabled_dir(&self, bin: &Path, stop: &AtomicBool) -> Option<&Path> {
        self.supported
            .get_or_init(|| {
                let supported = supports_feed(bin, stop, Duration::from_secs(2));
                if !supported && !stop.load(Ordering::Acquire) {
                    eprintln!(
                        "Papertoy: Renderer {} did not advertise --feed-dir in its help; starting wallpaper without a feed.",
                        bin.display()
                    );
                }
                supported
            })
            .then_some(self.dir.as_path())
    }
}

fn supports_feed(bin: &Path, stop: &AtomicBool, timeout: Duration) -> bool {
    let mut cmd = Command::new(bin);
    cmd.arg("--help");
    crate::native::protect_child(&mut cmd);
    // This runner bounds both the output and the wait, and kills the probe's
    // process group if it hangs (including helpers holding a pipe open).
    let reply =
        crate::validator::bounded(cmd, &[], Instant::now() + timeout, 128 * 1024, Some(stop));
    reply.is_ok_and(|reply| {
        let flag = b"--feed-dir";
        [&reply.stdout, &reply.diagnostics]
            .into_iter()
            .any(|bytes| bytes.windows(flag.len()).any(|part| part == flag))
    })
}

impl Renderer {
    pub(super) fn prepare_start(
        runtime: &Path,
        source: &ConfirmedProfile,
        bytes: &[u8],
    ) -> io::Result<PreparedStart> {
        let args = launch_args(source)?;
        let shader = shader(source).map_err(io::Error::other)?;
        // The child needs a filename only for startup. Never reopen provenance.
        let mut file = tempfile::Builder::new()
            .suffix(if shader.version() == 2 {
                ".ptbundle"
            } else {
                ".glsl"
            })
            .tempfile_in(runtime)?;
        file.write_all(bytes)?;
        Ok(PreparedStart { args, file })
    }

    pub fn start(
        bin: &Path,
        feed: Option<&WallpaperFeed>,
        runtime: &Path,
        source: &ConfirmedProfile,
        bytes: &[u8],
        stop: Arc<AtomicBool>,
        quiet_current: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<(Self, u8)> {
        let prepared = Self::prepare_start(runtime, source, bytes)?;
        Self::start_prepared(bin, feed, source, prepared, stop, quiet_current)
    }

    pub(super) fn start_prepared(
        bin: &Path,
        feed: Option<&WallpaperFeed>,
        source: &ConfirmedProfile,
        PreparedStart { args, file }: PreparedStart,
        stop: Arc<AtomicBool>,
        quiet_current: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<(Self, u8)> {
        let shader = shader(source).map_err(io::Error::other)?;
        let mut cmd = Command::new(bin);
        if shader.audio_app.is_some() {
            crate::native::clear_pipewire_overrides(&mut cmd);
        }
        cmd.args(args);
        if let Some(feed) = feed {
            quiet_current()?;
            if let Some(dir) = feed.enabled_dir(bin, &stop) {
                cmd.arg("--feed-dir").arg(dir);
            }
            if stop.load(Ordering::Acquire) {
                return Err(io::Error::other("quitting"));
            }
        }
        if shader.brightness != papertoy_profile_store::FULL_BRIGHTNESS {
            cmd.arg("--brightness").arg(shader.brightness.to_string());
        }
        if shader.version() == 2 {
            cmd.arg("--bundle");
        }
        cmd.arg(file.path())
            .process_group(0)
            .env("PAPERTOY_MANAGED", "1")
            .env("PAPERTOY_MANAGED_PARAMS", "1")
            .env("PAPERTOY_MANAGED_METER", "1")
            .env("PAPERTOY_MANAGED_BEAT_CLOCK", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let parent = std::process::id();
        // SAFETY: only async-signal-safe syscalls between fork and exec. Linux ties
        // PDEATHSIG to this spawning thread; that worker lives as long as its child.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        quiet_current()?;
        let mut child = cmd.spawn()?;
        let tx = child.stdin.take().unwrap();
        if shader.version() == 2 {
            // PaperToy reads one pipe window per display-loop iteration.
            // Reduce round trips for large RGBA payloads under render load.
            // Smaller kernel limits are fine; nonblocking writes handle them.
            // SAFETY: tx owns the live write end and the size is an int.
            unsafe {
                libc::fcntl(tx.as_raw_fd(), libc::F_SETPIPE_SZ, 1 << 20);
            }
        }
        let rx = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let mut r = Self {
            supports_params: false,
            supports_meter: false,
            supports_clock: false,
            clock_state: ClockState::Unavailable,
            pending_clock: None,
            meter_identity: 0,
            meter_id: METER_NAMESPACE - 1,
            meter_broken: false,
            content_id: shader.content_id(),
            version: shader.version(),
            brightness: shader.brightness,
            output: source.selected_output.clone(),
            render: source.render,
            overrides: source.overrides.clone(),
            audio: shader.audio,
            audio_app: shader.audio_app.map(str::to_owned),
            recipe: shader.recipe,
            audio_controls: shader.audio_controls,
            beat_clock: shader.beat_clock,
            child,
            tx: Some(tx),
            rx,
            log: Default::default(),
            stop,
        };
        nonblocking(r.tx.as_ref().unwrap().as_raw_fd())?;
        nonblocking(r.rx.as_raw_fd())?;
        let log = r.log.clone();
        let (drained, stderr_eof) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("renderer-stderr".into())
            .spawn(move || {
                let mut b = [0; 1024];
                while let Ok(n) = err.read(&mut b) {
                    if n == 0 {
                        break;
                    }
                    let mut tail = log.lock().unwrap();
                    let remove = (tail.len() + n).saturating_sub(LOG_BYTES);
                    tail.drain(..remove);
                    tail.extend_from_slice(&b[..n]);
                }
                let _ = drained.send(());
            })?;
        let op = r
            .receive(0, Instant::now() + TIMEOUT, quiet_current)
            .map_err(|e| {
                // stdout EOF and stderr consumption race on separate threads. Only
                // wait on failure and bound it for a helper inheriting the pipe.
                let _ = stderr_eof.recv_timeout(Duration::from_millis(150));
                let reason = r.detail();
                if reason == "error: NoWlrLayerShellV1" {
                    io::Error::other("This Wayland compositor does not support wallpaper layer-shell (zwlr_layer_shell_v1). Use a layer-shell session such as Sway")
                } else {
                    io::Error::other(format!("{e}. {reason}"))
                }
            })?;
        if op != READY_CAPS {
            r.supports_params = matches!(op, READY_PARAMS | READY_PARAMS_METER);
            r.supports_meter = op == READY_PARAMS_METER;
        }
        if r.supports_clock {
            r.clock_state = ClockState::Waiting;
        }
        if r.supports_meter {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            r.meter_identity = NEXT.fetch_add(1, Ordering::Relaxed);
        }
        Ok((r, op))
    }
    pub fn meter_identity(&self) -> Option<u64> {
        (self.supports_meter && self.audio == AudioMode::SystemPlayback)
            .then_some(self.meter_identity)
    }

    pub fn clock_report(&self) -> ClockState {
        if self
            .pending_clock
            .as_ref()
            .is_some_and(|q| q.since.elapsed() > Duration::from_secs(2))
        {
            ClockState::Delayed
        } else {
            self.clock_state
        }
    }

    pub fn clock_pending(&self) -> bool {
        self.pending_clock.is_some()
    }

    #[cfg(test)]
    pub(crate) fn set_clock_state_for_test(&mut self, state: ClockState) {
        self.clock_state = state;
    }

    pub fn queue_clock(&mut self) -> io::Result<()> {
        if !self.supports_clock
            || !self.beat_clock.enabled
            || self.clock_pending()
            || self.meter_broken
        {
            return Ok(());
        }
        let Some(tx) = self.tx.as_mut() else {
            return Ok(());
        };
        let id = self
            .meter_id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("telemetry IDs exhausted"))?;
        // This single header is less than PIPE_BUF: a nonblocking pipe accepts
        // it in full or writes nothing. Never block a wallpaper on observation.
        match tx.write(&header(self.version, 0x09, id, 0)) {
            Ok(16) => {
                self.meter_id = id;
                self.pending_clock = Some(PendingClock {
                    id,
                    since: Instant::now(),
                    bytes: [0; 33],
                    read: 0,
                });
                Ok(())
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(())
            }
            Err(e) => Err(e),
            Ok(_) => Err(io::Error::other("incomplete beat clock query")),
        }
    }

    fn drain_clock(&mut self) -> io::Result<ClockDrain> {
        let Some(q) = self.pending_clock.as_mut() else {
            return Ok(ClockDrain::Idle);
        };
        loop {
            let end = if q.read < 16 { 16 } else { q.bytes.len() };
            match self.rx.read(&mut q.bytes[q.read..end]) {
                Ok(0) => return Err(io::Error::other("renderer closed control pipe")),
                Ok(n) => q.read += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    return Ok(ClockDrain::Pending);
                }
                Err(e) => return Err(e),
            }
            if q.read == 16 {
                if q.bytes[..16] == header(self.version, loss(self.version), 0, 0) {
                    self.pending_clock = None;
                    return Ok(ClockDrain::OutputLost);
                }
                if q.bytes[..16] != header(self.version, CLOCK_STATUS, q.id, 17) {
                    return Err(io::Error::other("invalid or stale beat clock reply"));
                }
            }
            if q.read == q.bytes.len() {
                let data = q.bytes[16..].try_into().unwrap();
                self.pending_clock = None;
                self.clock_state =
                    ClockState::decode(data, self.beat_clock.port, self.clock_state)?;
                return Ok(ClockDrain::Idle);
            }
        }
    }

    fn finish_clock(
        &mut self,
        deadline: Instant,
        guard: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<bool> {
        if !self.clock_pending() {
            return Ok(false);
        }
        let mut lost = false;
        let stop = self.stop.clone();
        let pipe = (self.rx.as_raw_fd(), libc::POLLIN);
        transfer(deadline, &stop, guard, 1, pipe, |_| {
            match self.drain_clock()? {
                ClockDrain::Pending => Err(io::ErrorKind::WouldBlock.into()),
                end => {
                    lost = end == ClockDrain::OutputLost;
                    Ok(1)
                }
            }
        })?;
        if lost {
            self.wait_absent(guard)?;
        }
        Ok(lost)
    }
    pub fn detail(&self) -> String {
        String::from_utf8_lossy(&self.log.lock().unwrap())
            .lines()
            .rev()
            .find(|s| s.chars().any(|c| !c.is_control() && !c.is_whitespace()))
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(220)
            .collect()
    }
    fn receive(
        &mut self,
        id: u64,
        deadline: Instant,
        quiet_current: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<u8> {
        let mut h = [0; 16];
        transfer(
            deadline,
            &self.stop,
            quiet_current,
            h.len(),
            (self.rx.as_raw_fd(), libc::POLLIN),
            |n| self.rx.read(&mut h[n..]),
        )?;
        if h == header(self.version, loss(self.version), 0, 0)
            || (id == 0 && h == header(self.version, WAITING, 0, 0))
        {
            self.wait_absent(quiet_current)?;
            return Ok(if id == 0 && h[3] == WAITING {
                WAITING
            } else {
                OUTPUT_LOST
            });
        }
        if id == 0 && h == header(self.version, READY_CAPS, 0, 4) {
            let mut caps = [0; 4];
            transfer(
                deadline,
                &self.stop,
                quiet_current,
                caps.len(),
                (self.rx.as_raw_fd(), libc::POLLIN),
                |n| self.rx.read(&mut caps[n..]),
            )?;
            let caps = u32::from_le_bytes(caps);
            self.supports_params = caps & 1 != 0;
            self.supports_meter = caps & 2 != 0;
            self.supports_clock = caps & 4 != 0;
        } else if h[3] == READY_CAPS
            || h[3] == WAITING
            || h[3] == loss(self.version)
            || h[3] == OUTPUT_LOST
            || h != header(self.version, h[3], id, 0)
        {
            return Err(io::Error::other("invalid or stale renderer reply"));
        }
        // Pipes can still deliver a complete, matching reply after their owner
        // dies. Never use that reply as permission to save/report a live trial.
        if let Err(e) = self.check_alive() {
            return if self.poll_output_lost(quiet_current)? {
                Ok(OUTPUT_LOST)
            } else {
                Err(e)
            };
        }
        Ok(h[3])
    }
    pub fn request(
        &mut self,
        op: u8,
        id: u64,
        bytes: &[u8],
        quiet_current: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<u8> {
        let deadline = Instant::now() + TIMEOUT;
        let limit = if self.version == 2 {
            crate::bundle::MAX
        } else {
            store::MAX_SHADER_SOURCE_BYTES
        };
        let valid = match op {
            1 => (1..=limit).contains(&bytes.len()),
            2 | 3 => bytes.is_empty(),
            OP_SET_PARAMS => self.supports_params && bytes.len() == 12,
            OP_APPLY_WITH_PARAMS => {
                self.supports_params && (13..=limit + 12).contains(&bytes.len())
            }
            _ => false,
        };
        if id == 0 || id >= METER_NAMESPACE || !valid || self.meter_broken {
            return Err(io::Error::other("invalid renderer request"));
        }
        if self.finish_clock(deadline, quiet_current)? {
            return Ok(OUTPUT_LOST);
        }
        for part in [&header(self.version, op, id, bytes.len() as u32)[..], bytes] {
            if let Err(e) = transfer(
                deadline,
                &self.stop,
                quiet_current,
                part.len(),
                (self.tx.as_ref().unwrap().as_raw_fd(), libc::POLLOUT),
                |n| self.tx.as_mut().unwrap().write(&part[n..]),
            ) {
                self.meter_broken = true;
                // Output loss can race writing even the request header. A
                // broken pipe alone is not evidence that the output went away.
                if e.kind() == io::ErrorKind::BrokenPipe && self.poll_output_lost(quiet_current)? {
                    return Ok(OUTPUT_LOST);
                }
                return Err(e);
            }
        }
        let result = self.receive(id, deadline, quiet_current);
        self.meter_broken |= result.is_err();
        result
    }
    pub fn meter(
        &mut self,
        op: MeterOp,
        current: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<MeterReply> {
        if self.meter_identity().is_none() || self.meter_broken {
            return Err(io::Error::other("desktop meter is not negotiated"));
        }
        let id = self
            .meter_id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("meter IDs exhausted"))?;
        self.meter_id = id;
        let stop = self.stop.clone();
        let mut guard = || {
            if stop.load(Ordering::Acquire) {
                Err(io::Error::new(io::ErrorKind::Interrupted, "quitting"))
            } else {
                current()
            }
        };
        let mut sent = false;
        // Only a synchronous Disable ahead of a playback transaction should
        // encounter an outstanding clock query; idle meter pulls wait.
        if self.finish_clock(Instant::now() + TIMEOUT, &mut guard)? {
            return Ok(MeterReply::OutputLost);
        }
        let result = self.meter_exchange(
            op,
            id,
            Instant::now() + METER_TIMEOUT,
            &mut guard,
            &mut sent,
        );
        // Recheck before returning even a complete frame or timeout: a stop
        // may have arrived between the last guard and the pipe read.
        let result = guard().and(result);
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted)
        {
            if sent || self.meter_broken {
                // The child may be wedged inside this command. Neither a Disable
                // round trip nor the usual EOF courtesy period is safe here.
                self.meter_broken = true;
                self.tx.take();
                self.kill_group();
            }
            // A stop noticed before any byte was written leaves a healthy
            // pipe eligible for the final one-way Disable.
        } else {
            self.meter_broken |= !matches!(
                result,
                Ok(MeterReply::Ack | MeterReply::Data(_) | MeterReply::Unavailable)
            );
        }
        result
    }
    pub fn meter_aborted(&self) -> bool {
        self.tx.is_none()
    }
    /// Send at most one Disable frame on a healthy pipe that is about to close.
    /// The controller calls this only after a completed exchange with the meter
    /// still enabled. The nonblocking 16-byte write fits in PIPE_BUF; a full
    /// pipe is fine. Never poll, retry, or read its ACK.
    pub fn disable_meter_on_close(&mut self) {
        if self.meter_broken || self.meter_identity().is_none() {
            return;
        }
        // The caller must retire this pipe even if the write fails: an ACK
        // could otherwise be mistaken for the reply to a later transaction.
        self.meter_broken = true;
        if let Some(tx) = self.tx.as_mut()
            && let Some(id) = self.meter_id.checked_add(1)
        {
            self.meter_id = id;
            let _ = tx.write(&header(self.version, MeterOp::Disable as u8, id, 0));
        }
    }
    fn meter_exchange(
        &mut self,
        op: MeterOp,
        id: u64,
        deadline: Instant,
        guard: &mut dyn FnMut() -> io::Result<()>,
        sent: &mut bool,
    ) -> io::Result<MeterReply> {
        let stop = &self.stop;
        let request = header(self.version, op as u8, id, 0);
        let tx = self.tx.as_mut().unwrap();
        if let Err(e) = transfer(
            deadline,
            stop,
            guard,
            16,
            (tx.as_raw_fd(), libc::POLLOUT),
            |n| {
                let written = tx.write(&request[n..])?;
                *sent |= written != 0;
                Ok(written)
            },
        ) {
            if e.kind() == io::ErrorKind::BrokenPipe && self.poll_output_lost(guard)? {
                return Ok(MeterReply::OutputLost);
            }
            return Err(e);
        }
        let mut h = [0; 16];
        let pipe = (self.rx.as_raw_fd(), libc::POLLIN);
        transfer(deadline, stop, guard, h.len(), pipe, |n| {
            self.rx.read(&mut h[n..])
        })?;
        if h == header(self.version, loss(self.version), 0, 0) {
            self.wait_absent(guard)?;
            return Ok(MeterReply::OutputLost);
        }
        let reply = match op {
            MeterOp::Enable | MeterOp::Disable if h == header(self.version, METER_ACK, id, 0) => {
                MeterReply::Ack
            }
            MeterOp::Sample if h == header(self.version, METER_UNAVAILABLE, id, 0) => {
                MeterReply::Unavailable
            }
            MeterOp::Sample if h == header(self.version, METER_DATA, id, 8) => {
                let mut data = [0; 8];
                transfer(deadline, stop, guard, data.len(), pipe, |n| {
                    self.rx.read(&mut data[n..])
                })?;
                MeterReply::Data(data)
            }
            _ => return Err(io::Error::other("invalid or stale desktop meter reply")),
        };
        if let Err(e) = self.check_alive() {
            return if self.poll_output_lost(guard)? {
                Ok(MeterReply::OutputLost)
            } else {
                Err(e)
            };
        }
        Ok(reply)
    }
    /// Observe, but do not reap. The child's PID reserves our private process
    /// group ID until Drop has stopped any remaining recorder/helper in it.
    fn exit_info(&self) -> io::Result<Option<libc::siginfo_t>> {
        // SAFETY: valid initialized storage; only inspect SIGCHLD fields when
        // waitid reports a terminated child. This worker is its only waiter.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            loop {
                if libc::waitid(
                    libc::P_PID,
                    self.child.id(),
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                ) == 0
                {
                    return Ok((info.si_pid() != 0).then_some(info));
                }
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
    fn check_alive(&self) -> io::Result<()> {
        if let Some(info) = self.exit_info()? {
            // SAFETY: waitid returned a terminated child (see exit_info).
            return Err(io::Error::other(format!(
                "renderer exited (status {})",
                unsafe { info.si_status() }
            )));
        }
        Ok(())
    }
    pub fn poll_output_lost(
        &mut self,
        quiet_current: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<bool> {
        // Sample exit before reading, but give the child's still-buffered
        // terminal record precedence. Zig sends each header in one atomic write.
        let alive = self.check_alive();
        if self.clock_pending() {
            match self.drain_clock() {
                Ok(ClockDrain::Pending) => return alive.map(|()| false),
                Ok(ClockDrain::OutputLost) => {
                    return self.wait_absent(quiet_current).map(|()| true);
                }
                Ok(ClockDrain::Idle) => (),
                Err(e) => {
                    self.meter_broken = true;
                    return Err(e);
                }
            }
        }
        let mut b = [0; 16];
        let result = match self.rx.read(&mut b) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => alive.map(|()| false),
            Ok(16) if b == header(self.version, loss(self.version), 0, 0) => {
                self.wait_absent(quiet_current).map(|()| true)
            }
            Ok(0) => alive.and(Err(io::Error::other("renderer closed control pipe"))),
            Ok(_) => Err(io::Error::other("unsolicited renderer reply")),
            Err(e) => Err(e),
        };
        self.meter_broken |= result.is_err();
        result
    }
    fn wait_absent(&mut self, quiet_current: &mut dyn FnMut() -> io::Result<()>) -> io::Result<()> {
        self.meter_broken = true;
        // A complete terminal record starts a separate exit-verification
        // window, including when it arrived at the end of a short meter read.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            quiet_current()?;
            if let Some(info) = self.exit_info()? {
                // SAFETY: waitid returned a terminated child (see exit_info).
                let code = unsafe { info.si_status() };
                return if info.si_code == libc::CLD_EXITED && code == 3 {
                    Ok(())
                } else {
                    Err(io::Error::other(format!(
                        "unexpected absent-target exit {code}"
                    )))
                };
            }
            if Instant::now() >= deadline || self.stop.load(Ordering::Acquire) {
                return Err(io::Error::other("missing absent-target exit"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn kill_group(&self) {
        // SAFETY: process_group(0) created this group; the leader has not been
        // reaped. Never look up, adopt or signal a user-started renderer.
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        // EOF lets an active renderer tear down and reap its recorder first.
        // Bound that courtesy period: a wedged helper/renderer must not keep
        // capturing after Quit, an audio-mode change, or a failed Apply.
        if self.tx.take().is_some() && self.audio != AudioMode::Off {
            let deadline = Instant::now() + Duration::from_millis(300);
            while Instant::now() < deadline && matches!(self.exit_info(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.kill_group();
        let _ = self.child.wait();
    }
}

/// Refuse FIFOs/devices before reading, and put an upper bound on growth during the read.
pub fn read_source(path: &Path) -> io::Result<Vec<u8>> {
    read_source_with_flags(path, 0)
}

/// For files discovered as regular catalog entries, reject a later symlink.
pub fn read_library_source(path: &Path) -> io::Result<Vec<u8>> {
    read_source_with_flags(path, libc::O_NOFOLLOW)
}

fn read_source_with_flags(path: &Path, flags: libc::c_int) -> io::Result<Vec<u8>> {
    use papertoy_profile_store::MAX_SHADER_SOURCE_BYTES as MAX;
    use std::os::unix::fs::OpenOptionsExt;
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | flags)
        .open(path)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    let bundle = crate::bundle::path(path);
    let max = if bundle { crate::bundle::MAX } else { MAX };
    f.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bundle {
        crate::bundle::decode(&bytes)?;
        return Ok(bytes);
    }
    if bytes.is_empty() || bytes.len() > MAX || bytes.contains(&0) {
        return Err(io::Error::other(
            "expected 1..1048576 bytes of plain GLSL without NUL",
        ));
    }
    std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn help_peer(root: &Path, body: &str) -> PathBuf {
        let bin = root.join("selected renderer");
        let python = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        std::fs::write(
            &bin,
            format!("{python}\nimport sys\nassert sys.argv[1:] == ['--help']\n{body}"),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        bin
    }

    #[test]
    fn feed_probe_checks_both_help_streams_of_the_selected_binary() {
        let root = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        let timeout = Duration::from_secs(2);
        for (body, expected) in [
            ("print('--feed-dir <dir>')", true),
            (
                "print('--feed-dir <dir>', file=sys.stderr); sys.exit(1)",
                true,
            ),
            ("print('--no-audio')", false),
        ] {
            let bin = help_peer(root.path(), body);
            assert_eq!(supports_feed(&bin, &stop, timeout), expected);
        }
        assert!(!supports_feed(&root.path().join("missing"), &stop, timeout));
    }

    #[test]
    fn feed_probe_times_out_and_reaps_the_child() {
        let root = tempfile::tempdir().unwrap();
        let pid = root.path().join("pid");
        let bin = help_peer(
            root.path(),
            &format!(
                "import os, time\nwith open({pid:?}, 'w') as f: print(os.getpid(), file=f)\nprint('--feed-dir', flush=True)\ntime.sleep(30)"
            ),
        );
        let began = Instant::now();
        assert!(!supports_feed(
            &bin,
            &AtomicBool::new(false),
            Duration::from_millis(500)
        ));
        assert!(began.elapsed() < Duration::from_secs(2));
        let pid = std::fs::read_to_string(pid).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists());
    }

    fn meter_peer(version: u8, ready: u8, reply: &str) -> (tempfile::TempDir, Renderer, u8) {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("peer");
        let log = root.path().join("requests");
        // The package's check phase patches this shebang to its locked Python.
        let python = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        std::fs::write(
            &bin,
            format!(
                r#"{python}
import os, struct, sys, time
assert os.environ['PAPERTOY_MANAGED_PARAMS'] == os.environ['PAPERTOY_MANAGED_METER'] == '1'
assert os.environ['PAPERTOY_MANAGED_BEAT_CLOCK'] == '1'
version = {version}
def record(op, id, body=b'', ver=version):
    return struct.pack('>2sBBQI', b'PT', ver, op, id, len(body)) + body
def send(op, id, body=b'', ver=version):
    os.write(1, record(op, id, body, ver))
send({ready}, 0, struct.pack('<I', 7) if {ready} == 0x8a else b'')
while h := sys.stdin.buffer.read(16):
    _, ver, op, id, n = struct.unpack('>2sBBQI', h)
    assert ver == version
    body = sys.stdin.buffer.read(n)
    with open({log:?}, 'a') as f:
        print(op, id, len(body), file=f)
    if op in (6, 7, 8, 9):
        assert {ready} in (0x86, 0x8a) and not body
        {reply}
    else:
        send({{1: 0x81, 2: 0x82, 3: 0x83, 4: 0x85, 5: 0x81}}[op], id)
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let profile = ConfirmedProfile {
            selected_output: DisplayTarget::All,
            render: Default::default(),
            overrides: Default::default(),
            engine: store::Engine::PaperToy {
                content: if version == 1 {
                    PaperToyContent::Glsl {
                        shader_path: "/test.glsl".into(),
                        shader_source: "test".into(),
                    }
                } else {
                    PaperToyContent::Bundle {
                        origin: "/test.ptbundle".into(),
                        snapshot: store::BundleRef {
                            blake3: "a".repeat(64),
                            bytes: 4,
                        },
                    }
                },
                brightness: 100,
                audio: store::AudioSettings {
                    mode: AudioMode::SystemPlayback,
                    beat_clock: store::BeatClockSettings {
                        enabled: ready == READY_CAPS,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            },
        };
        let (renderer, op) = Renderer::start(
            &bin,
            None,
            root.path(),
            &profile,
            b"test",
            Default::default(),
            &mut || Ok(()),
        )
        .unwrap();
        (root, renderer, op)
    }

    const METER_OK: &str = "send(0x88, id, bytes(range(8))) if op == 7 else send(0x87, id)";
    fn pull(r: &mut Renderer, op: MeterOp) -> io::Result<MeterReply> {
        r.meter(op, &mut || Ok(()))
    }

    #[test]
    fn negotiated_clock_handles_lock_expiry_relock_and_separate_transaction_ids() {
        for version in [1, 2] {
            let (_root, mut renderer, op) = meter_peer(
                version,
                READY_CAPS,
                "send(0x87, id) if op == 6 else send(0x8b, id, struct.pack('<BIIIHH', 7 if id % 2 else 1, 12450 if id % 2 else 0, 0, 0, 0, 41920))",
            );
            assert_eq!(op, READY_CAPS);
            assert!(renderer.supports_params && renderer.supports_meter && renderer.supports_clock);
            assert_eq!(renderer.clock_state, ClockState::Waiting);
            assert_eq!(
                pull(&mut renderer, MeterOp::Enable).unwrap(),
                MeterReply::Ack
            );
            assert_eq!(
                renderer
                    .request(1, 1, b"candidate", &mut || Ok(()))
                    .unwrap(),
                SWAPPED
            );
            for expected in [
                ClockState::Locked {
                    bpm_centi: 12450,
                    playing: true,
                },
                ClockState::Expired,
                ClockState::Locked {
                    bpm_centi: 12450,
                    playing: true,
                },
            ] {
                renderer.queue_clock().unwrap();
                assert!(
                    !renderer
                        .finish_clock(Instant::now() + TIMEOUT, &mut || Ok(()))
                        .unwrap()
                );
                assert_eq!(renderer.clock_report(), expected);
            }
            assert_eq!(
                renderer.request(3, 1, &[], &mut || Ok(())).unwrap(),
                ROLLED_BACK
            );
        }
        for malformed in [
            "send(0x8b, id, bytes(16))",
            "send(0x8b, id + 1, bytes(17))",
            "send(0x8b, id, struct.pack('<BIIIHH', 1, 0, 0, 0, 0, 41921))",
        ] {
            let (_root, mut renderer, _) = meter_peer(1, READY_CAPS, malformed);
            renderer.queue_clock().unwrap();
            assert!(renderer.request(1, 1, b"test", &mut || Ok(())).is_err());
        }
        let (root, mut renderer, _) = meter_peer(1, READY_PARAMS_METER, METER_OK);
        renderer.queue_clock().unwrap();
        assert!(!renderer.clock_pending());
        assert!(!root.path().join("requests").exists());
    }

    #[test]
    fn slow_split_clock_reply_does_not_stop_renderer_or_alias_apply() {
        let (root, mut r, _) = meter_peer(
            1,
            READY_CAPS,
            "os.write(1, record(0x8b, id, struct.pack('<BIIIHH', 7, 12450, 1, 1, 0, 41920))[:12]); time.sleep(0.45); os.write(1, record(0x8b, id, struct.pack('<BIIIHH', 7, 12450, 1, 1, 0, 41920))[12:])",
        );
        r.queue_clock().unwrap();
        let until = Instant::now() + TIMEOUT;
        while !root.path().join("requests").exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        // An ordinary observation must return promptly even without a full
        // status frame. The next transaction drains this specific reply first.
        assert!(!r.poll_output_lost(&mut || Ok(())).unwrap());
        r.pending_clock.as_mut().unwrap().since = Instant::now() - Duration::from_secs(3);
        assert_eq!(r.clock_report(), ClockState::Delayed);
        r.queue_clock().unwrap();
        assert_eq!(
            r.request(1, 3, b"candidate", &mut || Ok(())).unwrap(),
            SWAPPED
        );
        assert_eq!(r.request(2, 3, b"", &mut || Ok(())).unwrap(), FINALIZED);
        assert_eq!(
            r.clock_report(),
            ClockState::Locked {
                bpm_centi: 12450,
                playing: true
            }
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("requests"))
                .unwrap()
                .lines()
                .filter(|l| l.starts_with("9 "))
                .count(),
            1
        );
    }

    #[test]
    fn meter_stop_before_first_byte_leaves_pipe_healthy_for_one_way_disable() {
        let (root, mut r, _) =
            meter_peer(1, READY_PARAMS_METER, "send(0x87, id) if op == 6 else None");
        assert_eq!(pull(&mut r, MeterOp::Enable).unwrap(), MeterReply::Ack);
        let stop = r.meter(MeterOp::Sample, &mut || {
            Err(io::ErrorKind::Interrupted.into())
        });
        assert_eq!(stop.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(!r.meter_aborted());
        r.disable_meter_on_close();
        r.disable_meter_on_close();
        assert!(r.request(1, 1, b"shader", &mut || Ok(())).is_err());
        drop(r);
        assert_eq!(
            std::fs::read_to_string(root.path().join("requests")).unwrap(),
            format!("6 {} 0\n8 {} 0\n", METER_NAMESPACE, METER_NAMESPACE + 2)
        );
    }

    #[test]
    fn meter_negotiation_matrix_never_sends_to_legacy_pt1_or_pt2() {
        for version in [1, 2] {
            for ready in [READY, READY_PARAMS, READY_PARAMS_METER] {
                let (root, mut r, op) = meter_peer(version, ready, METER_OK);
                assert_eq!(op, ready);
                assert_eq!(r.supports_params, ready != READY);
                assert_eq!(r.supports_meter, ready == READY_PARAMS_METER);
                if r.supports_meter {
                    assert_eq!(pull(&mut r, MeterOp::Enable).unwrap(), MeterReply::Ack);
                    assert_eq!(pull(&mut r, MeterOp::Disable).unwrap(), MeterReply::Ack);
                    assert_eq!(
                        std::fs::read_to_string(root.path().join("requests")).unwrap(),
                        format!("6 {} 0\n8 {} 0\n", METER_NAMESPACE, METER_NAMESPACE + 1)
                    );
                } else {
                    for op in [MeterOp::Enable, MeterOp::Sample, MeterOp::Disable] {
                        assert!(pull(&mut r, op).is_err());
                    }
                    assert_eq!(r.request(1, 1, b"shader", &mut || Ok(())).unwrap(), SWAPPED);
                    assert_eq!(
                        std::fs::read_to_string(root.path().join("requests")).unwrap(),
                        "1 1 6\n"
                    );
                }
            }
        }
    }

    #[test]
    fn meter_accepts_fragmented_frames_and_unavailable_without_poisoning_apply() {
        for version in [1, 2] {
            let (_root, mut r, _) = meter_peer(
                version,
                READY_PARAMS_METER,
                r#"
        if op == 6 or op == 8: send(0x87, id)
        elif id % 2 == 0: send(0x89, id)
        else:
            msg = record(0x88, id, bytes(range(8)))
            for part in (msg[:3], msg[3:19], msg[19:]):
                os.write(1, part)
                time.sleep(.002)
"#,
            );
            assert_eq!(pull(&mut r, MeterOp::Enable).unwrap(), MeterReply::Ack);
            assert_eq!(
                pull(&mut r, MeterOp::Sample).unwrap(),
                MeterReply::Data([0, 1, 2, 3, 4, 5, 6, 7])
            );
            assert_eq!(
                pull(&mut r, MeterOp::Sample).unwrap(),
                MeterReply::Unavailable
            );
            assert_eq!(pull(&mut r, MeterOp::Disable).unwrap(), MeterReply::Ack);
            assert_eq!(r.request(1, 1, b"shader", &mut || Ok(())).unwrap(), SWAPPED);
        }
    }

    #[test]
    fn invalid_meter_frames_cannot_escape_into_a_later_trial() {
        for (op, reply) in [
            (MeterOp::Enable, "send(0x87, id, b'x')"),
            (MeterOp::Disable, "send(0x89, id)"),
            (MeterOp::Sample, "send(0x88, id, b'1234567')"),
            (MeterOp::Sample, "send(0x89, id, b'x')"),
            (MeterOp::Sample, "send(0x89, id + 1)"),
            (MeterOp::Sample, "send(0x89, id, ver=2)"),
            (MeterOp::Sample, "send(0x87, id)"),
            (MeterOp::Sample, "send(0x81, id)"),
            (
                MeterOp::Sample,
                "os.write(1, record(0x88, id, bytes(8))[:19]); os._exit(0)",
            ),
            (
                MeterOp::Sample,
                "os.write(1, record(0x88, id, bytes(8))[:19]); time.sleep(2)",
            ),
        ] {
            let (root, mut r, _) = meter_peer(1, READY_PARAMS_METER, reply);
            let start = Instant::now();
            assert!(pull(&mut r, op).is_err(), "{reply}");
            assert!(start.elapsed() < Duration::from_secs(1), "{reply}");
            assert!(r.request(1, 1, b"shader", &mut || Ok(())).is_err());
            assert_eq!(
                std::fs::read_to_string(root.path().join("requests"))
                    .unwrap()
                    .lines()
                    .count(),
                1
            );
        }
    }

    #[test]
    fn meter_preserves_terminal_loss_and_checks_exit_status() {
        for version in [1, 2] {
            for exit in [3, 9] {
                let reply = format!("send({}, 0); os._exit({exit})", loss(version));
                let (_root, mut r, _) = meter_peer(version, READY_PARAMS_METER, &reply);
                let result = pull(&mut r, MeterOp::Sample);
                if exit == 3 {
                    assert_eq!(result.unwrap(), MeterReply::OutputLost);
                } else {
                    assert!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("unexpected absent-target exit")
                    );
                }
            }
        }
    }

    #[test]
    fn meter_interleaves_with_each_trial_operation_using_disjoint_ids() {
        for version in [1, 2] {
            let (root, mut r, _) = meter_peer(version, READY_PARAMS_METER, METER_OK);
            pull(&mut r, MeterOp::Enable).unwrap();
            let mut expected = vec![format!("6 {} 0", METER_NAMESPACE)];
            for (index, (op, id, body, reply)) in [
                (OP_SET_PARAMS, 1, &[0; 12][..], PARAMS_PREPARED),
                (1, 1, &b"shader"[..], SWAPPED),
                (2, 1, &[][..], FINALIZED),
                (OP_APPLY_WITH_PARAMS, 2, &[0; 13][..], SWAPPED),
                (3, 2, &[][..], ROLLED_BACK),
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(r.request(op, id, body, &mut || Ok(())).unwrap(), reply);
                assert_eq!(
                    pull(&mut r, MeterOp::Sample).unwrap(),
                    MeterReply::Data([0, 1, 2, 3, 4, 5, 6, 7])
                );
                expected.push(format!("{op} {id} {}", body.len()));
                expected.push(format!("7 {} 0", METER_NAMESPACE + index as u64 + 1));
            }
            assert!(r.request(2, METER_NAMESPACE, &[], &mut || Ok(())).is_err());
            assert_eq!(
                std::fs::read_to_string(root.path().join("requests"))
                    .unwrap()
                    .lines()
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
    #[test]
    fn managed_params_match_papertoy_records() {
        use store::{AudioRecipe::*, AudioVisualStyle::*};
        for (effect, recipe) in [
            ShaderOnly,
            SoftGlow,
            PulseZoom,
            HeatShift,
            ImpactFlash,
            ShockRing,
            PrismBloom,
            BassRipple,
            KaleidoPulse,
            FilmGrain,
            RadialBlur,
            VignettePulse,
            ScanlineSync,
            ChromaSplit,
            ZoomTwist,
            VelvetPulse,
            HorizonSway,
        ]
        .into_iter()
        .enumerate()
        {
            for (style, visual_style) in [
                Blend, Pulse, Drift, Strobe, Heat, Aurora, Liquid, Prism, Vortex,
            ]
            .into_iter()
            .enumerate()
            {
                for flags in 0..4 {
                    let controls = store::AudioControls {
                        time_reactive: flags & 1 != 0,
                        visual_reactive: flags & 2 != 0,
                        time_strength_percent: 135,
                        visual_strength_percent: 1000,
                        visual_style,
                        recipe_strength_percent: 33,
                        bind_audio_channel0: true,
                    };
                    assert_eq!(
                        encode_render_params(78, recipe, controls),
                        [
                            1,
                            78,
                            flags,
                            style as u8,
                            effect as u8,
                            33,
                            0,
                            135,
                            3,
                            232,
                            0,
                            0
                        ]
                    );
                }
            }
        }
    }
    #[test]
    fn versions_and_terminal_statuses_are_session_scoped() {
        for version in [1, 2] {
            for op in [1, 2, 3] {
                let len = if op == 1 { 0x12345 } else { 0 };
                let h = header(version, op, 0x0102030405060708, len);
                assert_eq!(&h[..12], &[b'P', b'T', version, op, 1, 2, 3, 4, 5, 6, 7, 8]);
                assert_eq!(&h[12..], &len.to_be_bytes());
            }
        }
        assert_eq!(loss(1), 0x96);
        assert_eq!(loss(2), 0x95);
        assert_ne!(loss(2), RESOURCE_LIMIT);
    }
    #[test]
    fn modern_audio_argv_respects_shader_kind_and_active_response() {
        use store::{
            AudioControls, AudioRecipe, AudioSettings, AudioVisualStyle, BundleRef, Engine,
            PaperToyContent,
        };
        for bundled in [false, true] {
            let mut p = ConfirmedProfile {
                selected_output: DisplayTarget::All,
                render: Default::default(),
                overrides: Default::default(),
                engine: Engine::PaperToy {
                    content: if bundled {
                        PaperToyContent::Bundle {
                            origin: "/test.ptbundle".into(),
                            snapshot: BundleRef {
                                blake3: "a".repeat(64),
                                bytes: 1,
                            },
                        }
                    } else {
                        PaperToyContent::Glsl {
                            shader_path: "/test.glsl".into(),
                            shader_source: "test".into(),
                        }
                    },
                    brightness: 100,
                    audio: AudioSettings::default(),
                },
            };
            for (recipe, id) in [
                (AudioRecipe::PulseZoom, "pulse-zoom"),
                (AudioRecipe::HeatShift, "heat-shift"),
                (AudioRecipe::ImpactFlash, "impact-flash"),
                (AudioRecipe::ShockRing, "shock-ring"),
                (AudioRecipe::PrismBloom, "prism-bloom"),
                (AudioRecipe::BassRipple, "bass-ripple"),
                (AudioRecipe::KaleidoPulse, "kaleido-pulse"),
                (AudioRecipe::FilmGrain, "film-grain"),
                (AudioRecipe::RadialBlur, "radial-blur"),
                (AudioRecipe::VignettePulse, "vignette-pulse"),
                (AudioRecipe::ScanlineSync, "scanline-sync"),
                (AudioRecipe::ChromaSplit, "chroma-split"),
                (AudioRecipe::ZoomTwist, "zoom-twist"),
                (AudioRecipe::VelvetPulse, "velvet-pulse"),
                (AudioRecipe::HorizonSway, "horizon-sway"),
            ] {
                for (visual_style, style_id) in [
                    (AudioVisualStyle::Pulse, "pulse"),
                    (AudioVisualStyle::Drift, "drift"),
                    (AudioVisualStyle::Strobe, "strobe"),
                    (AudioVisualStyle::Heat, "heat"),
                    (AudioVisualStyle::Aurora, "aurora"),
                    (AudioVisualStyle::Liquid, "liquid"),
                    (AudioVisualStyle::Prism, "prism"),
                    (AudioVisualStyle::Vortex, "vortex"),
                ] {
                    for mode in [AudioMode::Off, AudioMode::SystemPlayback] {
                        for visual_reactive in [false, true] {
                            let Engine::PaperToy { audio, .. } = &mut p.engine else {
                                panic!()
                            };
                            *audio = AudioSettings {
                                mode,
                                audio_app: None,
                                recipe,
                                controls: AudioControls {
                                    recipe_strength_percent: 70,
                                    visual_reactive,
                                    visual_style,
                                    bind_audio_channel0: true,
                                    ..Default::default()
                                },
                                beat_clock: Default::default(),
                            };
                            let args = launch_args(&p).unwrap();
                            let mut want = vec!["--all-displays"];
                            if mode == AudioMode::Off {
                                want.push("--no-audio");
                            } else {
                                want.push("--audio-reactive");
                                if visual_reactive {
                                    want.extend([
                                        "--audio-visual-reactive",
                                        "--audio-visual-strength",
                                        "1",
                                        "--audio-visual-style",
                                        style_id,
                                    ]);
                                }
                                want.extend([
                                    "--audio-recipe",
                                    id,
                                    "--audio-recipe-strength",
                                    "0.7",
                                ]);
                                if !bundled {
                                    want.extend(["--channel", "0=audio"]);
                                }
                            }
                            assert_eq!(args, want);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wallpaper_audio_argv_is_explicit_and_strengths_never_enable_effects() {
        use papertoy_profile_store::{AudioControls, AudioRecipe};
        let mut p = ConfirmedProfile {
            selected_output: DisplayTarget::All,
            render: Default::default(),
            overrides: Default::default(),
            engine: papertoy_profile_store::Engine::PaperToy {
                content: papertoy_profile_store::PaperToyContent::Glsl {
                    shader_path: "/test.glsl".into(),
                    shader_source: "test".into(),
                },
                brightness: 100,
                audio: papertoy_profile_store::AudioSettings {
                    mode: AudioMode::Off,
                    audio_app: None,
                    recipe: AudioRecipe::SoftGlow,
                    controls: AudioControls {
                        time_reactive: true,
                        time_strength_percent: 135,
                        visual_reactive: true,
                        visual_strength_percent: 205,
                        recipe_strength_percent: 45,
                        ..Default::default()
                    },
                    beat_clock: Default::default(),
                },
            },
        };
        fn audio(p: &mut ConfirmedProfile) -> &mut papertoy_profile_store::AudioSettings {
            let papertoy_profile_store::Engine::PaperToy { audio, .. } = &mut p.engine else {
                panic!()
            };
            audio
        }
        assert_eq!(launch_args(&p).unwrap(), ["--all-displays", "--no-audio"]);
        for named in [false, true] {
            p.selected_output = if named {
                DisplayTarget::Named("DP-1".into())
            } else {
                DisplayTarget::All
            };
            for (mode, capture) in [
                (AudioMode::Off, None),
                (AudioMode::Microphone, Some("source")),
                (AudioMode::SystemAndMicrophone, Some("both")),
                (AudioMode::SystemPlayback, None),
            ] {
                audio(&mut p).mode = mode;
                for time in [false, true] {
                    for visual in [false, true] {
                        for glow in [false, true] {
                            audio(&mut p).controls.time_reactive = time;
                            audio(&mut p).controls.visual_reactive = visual;
                            audio(&mut p).recipe = if glow {
                                AudioRecipe::SoftGlow
                            } else {
                                AudioRecipe::ShaderOnly
                            };
                            let mut want = Vec::new();
                            if !named {
                                want.push("--all-displays");
                            }
                            want.push(if mode == AudioMode::Off {
                                "--no-audio"
                            } else {
                                "--audio-reactive"
                            });
                            if let Some(value) = capture {
                                want.extend(["--audio-capture", value]);
                            }
                            if named {
                                want.extend(["--output", "DP-1"]);
                            }
                            if mode == AudioMode::Off {
                                assert_eq!(launch_args(&p).unwrap(), want);
                                continue;
                            }
                            if time {
                                want.extend([
                                    "--audio-time-reactive",
                                    "--audio-time-strength",
                                    "1.35",
                                ]);
                            }
                            if visual {
                                want.extend([
                                    "--audio-visual-reactive",
                                    "--audio-visual-strength",
                                    "2.05",
                                ]);
                            }
                            if glow {
                                want.extend([
                                    "--audio-recipe",
                                    "soft-glow",
                                    "--audio-recipe-strength",
                                    "0.45",
                                ]);
                            }
                            assert_eq!(launch_args(&p).unwrap(), want);
                        }
                    }
                }
            }
        }
        p.selected_output = DisplayTarget::Named("DP-1".into());
        audio(&mut p).controls = AudioControls::default();
        assert_eq!(
            launch_args(&p).unwrap(),
            [
                "--audio-reactive",
                "--output",
                "DP-1",
                "--audio-recipe",
                "soft-glow"
            ]
        );
        assert_eq!(
            [0, 1, 70, 100, 1000].map(strength),
            ["0", "0.01", "0.7", "1", "10"]
        );
    }

    #[test]
    fn managed_scale_uses_one_size_per_scope_and_literal_connector_names() {
        let relative = |p| RenderPreferences {
            render_scale_percent: Some(p),
            ..Default::default()
        };
        let overrides = [
            (
                "HEADLESS-1".into(),
                RenderPreferences {
                    fps_cap: Some(30),
                    ..relative(50)
                },
            ),
            ("X:2".into(), relative(75)),
            (
                "X:3".into(),
                RenderPreferences {
                    resolution: Some([320, 180]),
                    ..Default::default()
                },
            ),
            (
                "X:4".into(),
                RenderPreferences {
                    fps_cap: Some(20),
                    ..relative(100)
                },
            ),
            ("X:5".into(), relative(100)),
            (
                "X:6".into(),
                RenderPreferences {
                    fps_cap: Some(20),
                    ..Default::default()
                },
            ),
            ("X:7".into(), RenderPreferences::default()),
        ]
        .into();
        let args = managed_args(&DisplayTarget::All, relative(75), &overrides).unwrap();
        assert_eq!(
            args,
            [
                "--all-displays",
                "--render-scale",
                "0.75",
                "--render-override",
                "render-scale=0.5:30:HEADLESS-1",
                "--render-override",
                "render-scale=0.75::X:2",
                "--render-override",
                "320x180::X:3",
                "--render-override",
                "render-scale=1:20:X:4",
                "--render-override",
                "render-scale=1::X:5",
                "--render-override",
                ":20:X:6"
            ]
        );
        assert_eq!(
            managed_args(
                &DisplayTarget::Named("DP-1".into()),
                relative(50),
                &overrides
            )
            .unwrap(),
            ["--output", "DP-1", "--render-scale", "0.5"]
        );
        assert_eq!(
            display_args(&DisplayTarget::All, relative(100)).unwrap(),
            ["--all-displays"]
        );
        assert!(
            display_args(
                &DisplayTarget::All,
                RenderPreferences {
                    resolution: Some([1, 1]),
                    ..relative(75)
                }
            )
            .is_err()
        );
    }

    #[test]
    fn independent_overrides_are_single_argv_values_for_one_literal_output() {
        let display_args =
            |name: &str, prefs| super::display_args(&DisplayTarget::Named(name.into()), prefs);
        let default = RenderPreferences::default();
        assert_eq!(display_args("DP-1", default).unwrap(), ["--output", "DP-1"]);
        assert_eq!(
            display_args(
                "Monitor A",
                RenderPreferences {
                    fps_cap: Some(24),
                    ..default
                }
            )
            .unwrap(),
            ["--output", "Monitor A", "--frame-rate", "24"]
        );
        assert_eq!(
            display_args(
                "DP-2",
                RenderPreferences {
                    resolution: Some([1, 8]),
                    ..default
                }
            )
            .unwrap(),
            ["--output", "DP-2", "--resolution", "1x8"]
        );
        for output in [" DP-2", "DP-2 ", "", "--demo", "id=DP-1", "A,B", "A\nB"] {
            assert!(display_args(output, default).is_err());
        }
        assert!(
            display_args(
                "DP-1",
                RenderPreferences {
                    fps_cap: Some(0),
                    ..default
                }
            )
            .is_err()
        );
    }
}
