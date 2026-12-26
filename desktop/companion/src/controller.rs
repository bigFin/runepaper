//! Serialized worker: confirmed snapshots never come back from the UI.
mod independent;
#[cfg(test)]
mod tests;
use crate::{
    live_meter::{Demand, Ticket},
    playback_gate::PlaybackGate,
    recovery::{self, Intent},
    screensaver::{self, ScreensaverState},
    wire::{self, ClockState, MeterOp, MeterReply, OwnedRenderer, Renderer},
};
use independent::{Change, Slot};
use papertoy_profile_store::{
    self as store, AudioControls, AudioMode, AudioRecipe, ConfirmedProfile, DisplayTarget,
    OutputOverrides, RenderPreferences, SavedProfile, StoreError, WallpaperProfile,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU16, Ordering},
    mpsc::{Receiver, RecvTimeoutError},
};
use std::time::{Duration, Instant};

const QUIET_POLL: Duration = Duration::from_millis(150);
const METER_INTERVAL: Duration = Duration::from_millis(200);
const CLOCK_INTERVAL: Duration = Duration::from_millis(400);
const METER_REVOCATION_POLL: Duration = Duration::from_millis(20);
const METER_QUIET_POLL: Duration = Duration::from_millis(10);
const SAVE_POLL: Duration = Duration::from_millis(25);
const PRESET_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(test)]
type BeforeProfileOperation = Box<dyn FnOnce(&Path) + Send>;

pub enum ShaderSource {
    Library(PathBuf),
    Favorite(PathBuf),
    CommunityFavorite(PathBuf, &'static str),
    CommunityBundle(PathBuf, &'static [u8]),
    Imported(PathBuf, blake3::Hash),
    Confirmed,
    ConfirmedOn(String),
    SharedSnapshot(SharedShader),
}

/// Identity of a previously confirmed shared shader, independent of its
/// library file or the connector currently holding the saved bytes.
#[derive(Clone)]
pub struct SharedShader {
    path: PathBuf,
    content: wire::ContentId,
}

impl SharedShader {
    pub(super) const MISSING: &str = "The previous shared shader is no longer saved. Select a shader in Library before applying.";

    pub(super) fn from_single(wallpaper: &WallpaperProfile, path: &Path) -> Option<Self> {
        let store::Engine::PaperToy { content, .. } = &wallpaper.single()?.engine else {
            return None;
        };
        (Self::origin(content) == path).then(|| Self {
            path: path.to_owned(),
            content: wire::ContentId::of(content),
        })
    }

    fn origin(content: &store::PaperToyContent) -> &Path {
        Path::new(match content {
            store::PaperToyContent::Glsl { shader_path, .. } => shader_path,
            store::PaperToyContent::Bundle { origin, .. } => origin,
        })
    }

    pub(super) fn resolve<'a>(
        &self,
        wallpaper: &'a WallpaperProfile,
    ) -> Option<&'a store::PaperToyContent> {
        fn content(engine: &store::Engine) -> Option<&store::PaperToyContent> {
            match engine {
                store::Engine::PaperToy { content, .. } => Some(content),
                _ => None,
            }
        }
        let matches = |candidate: &&store::PaperToyContent| {
            self.path == Self::origin(candidate) && self.content == wire::ContentId::of(candidate)
        };
        match wallpaper {
            WallpaperProfile::Independent { assignments, .. } => assignments
                .values()
                .filter_map(|a| content(&a.engine))
                .find(matches),
            _ => content(&wallpaper.single()?.engine).filter(matches),
        }
    }
}

pub enum Action {
    #[cfg(test)]
    Restore,
    #[cfg(test)]
    LoginRestore,
    LoadDraft,
    ConfirmMicrophone(u64),
    CancelMicrophone,
    Pause,
    Resume,
    ResumeFromQuiet,
    ExitQuietThen(Box<Action>),
    SetQuiet(bool),
    Apply(
        ShaderSource,
        DisplayTarget,
        RenderPreferences,
        AudioMode,
        AudioRecipe,
        AudioControls,
        store::BeatClockSettings,
        OutputOverrides,
        Option<String>,
        u8,
    ),
    ApplyPipes(ConfirmedProfile),
    ApplyDrop(ConfirmedProfile),
    ApplyPaperX(ConfirmedProfile),
    DropLive(Option<String>, crate::drop::LiveAction),
    PerformanceKnobs(Option<String>, crate::performance::Knobs),
    Control(Box<Action>, Option<String>, crate::control::Reply),
    ApplyScene(WallpaperProfile),
    PlaylistNext(Box<Action>, bool),
    PerMonitor(Box<Action>),
    RemoveAssignment(String),
    MoveAudio(String),
    CopyShared,
    UseAsScreensaver(PathBuf),
    SetScreensaverEnabled(bool),
    StartScreensaverNow(Vec<String>),
    StartPaperXScreensaver(store::Engine),
    Retry,
}
impl Action {
    pub(crate) fn is_apply_submission(&self) -> bool {
        if let Self::Control(action, ..) = self {
            return action.is_apply_submission();
        }
        self.can_exit_quiet()
            || matches!(
                self,
                Self::MoveAudio(_)
                    | Self::CopyShared
                    | Self::RemoveAssignment(_)
                    | Self::PlaylistNext(..)
            )
    }

    pub(crate) fn can_exit_quiet(&self) -> bool {
        match self {
            Self::Apply(..)
            | Self::ApplyPipes(_)
            | Self::ApplyDrop(_)
            | Self::ApplyPaperX(_)
            | Self::ApplyScene(_) => true,
            Self::PerMonitor(inner) => matches!(
                **inner,
                Self::Apply(..) | Self::ApplyPipes(_) | Self::ApplyDrop(_) | Self::ApplyPaperX(_)
            ),
            _ => false,
        }
    }
}
pub struct Job(pub u64, pub Action, pub u64);
impl Job {
    fn stops_playback(&self, quiet_epoch: u64) -> bool {
        matches!(self.1, Action::Pause)
            || (matches!(self.1, Action::SetQuiet(true)) && self.2 == quiet_epoch)
    }
}

struct Inbox {
    incoming: Receiver<Job>,
    ready: VecDeque<Job>,
}
impl Inbox {
    fn recv_timeout(&mut self, timeout: Duration) -> Result<Job, RecvTimeoutError> {
        self.ready
            .pop_front()
            .map_or_else(|| self.incoming.recv_timeout(timeout), Ok)
    }

    // The meter is the sole pipe owner, so check for an urgent stop while
    // polling I/O. Retain every job in FIFO order for the regular loop.
    fn stop_pending(&mut self, quiet_epoch: u64) -> bool {
        if self.ready.iter().any(|job| job.stops_playback(quiet_epoch)) {
            return true;
        }
        // Bound work per pipe poll. The UI inbox holds at most two jobs.
        for _ in 0..2 {
            match self.incoming.try_recv() {
                Ok(job) => {
                    let urgent = job.stops_playback(quiet_epoch);
                    self.ready.push_back(job);
                    if urgent {
                        return true;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return self.ready.is_empty(),
            }
        }
        false
    }
}
#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Playback {
    #[default]
    Idle,
    Running,
    Paused,
}
#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Quiet {
    #[default]
    Off,
    On,
    Unavailable,
}

pub(super) fn playlist_playing(quiet: Quiet, running: bool) -> bool {
    quiet == Quiet::Off && running
}

pub(super) fn playlist_microphone(wallpaper: &WallpaperProfile) -> bool {
    match wallpaper {
        WallpaperProfile::Independent { assignments, .. } => assignments
            .values()
            .any(|a| a.engine.audio_mode().uses_microphone()),
        WallpaperProfile::Shared(p) | WallpaperProfile::LegacyNamed(p) => {
            p.engine.audio_mode().uses_microphone()
        }
    }
}
impl Quiet {
    pub fn blocks_playback(self) -> bool {
        self != Self::Off
    }
    pub fn toggle_label(self) -> &'static str {
        if self == Self::On {
            "Turn off Quiet mode"
        } else {
            "Turn on Quiet mode"
        }
    }
    pub fn status(self) -> &'static str {
        match self {
            Self::Off => "Quiet mode is off.",
            Self::On => "Quiet mode is on.",
            Self::Unavailable => "Quiet mode status is unavailable.",
        }
    }
}
struct QuietWatch {
    state: Quiet,
    identity: Option<(u64, u64)>,
    record: Option<File>,
    epoch: u64,
    next_poll: Instant,
}
impl QuietWatch {
    fn new(dir: &Path) -> Self {
        let mut watch = Self {
            state: Quiet::Off,
            identity: None,
            record: None,
            epoch: 0,
            next_poll: Instant::now(),
        };
        watch.refresh(dir, true);
        watch.epoch = 0; // The UI starts with this snapshot, not an earlier one.
        watch
    }
    fn refresh(&mut self, dir: &Path, force: bool) {
        let now = Instant::now();
        if !force && now < self.next_poll {
            return;
        }
        self.next_poll = now + QUIET_POLL;
        let (state, identity, pin) = match crate::quiet::open_profile(dir)
            .and_then(|profile| crate::quiet::snapshot_in(profile.as_ref()))
        {
            Ok((snapshot, file)) => (
                if snapshot.enabled {
                    Quiet::On
                } else {
                    Quiet::Off
                },
                snapshot.identity,
                file,
            ),
            Err(e) => {
                if self.state != Quiet::Unavailable {
                    eprintln!("Papertoy: Cannot read Quiet mode in {}: {e}", dir.display());
                }
                (Quiet::Unavailable, None, None)
            }
        };
        if (state, identity) != (self.state, self.identity) {
            self.state = state;
            self.identity = identity;
            self.epoch += 1;
        }
        // Pin the observed inode until after the replacement has been opened.
        // Otherwise a rapid On/Off could reuse the old Off inode number.
        self.record = pin;
    }
    fn guard(&mut self, dir: &Path) -> impl FnMut() -> io::Result<()> {
        let epoch = self.epoch;
        let mut first = true;
        move || {
            self.refresh(dir, std::mem::take(&mut first));
            if self.epoch != epoch || self.state.blocks_playback() {
                Err(io::Error::other("Quiet mode changed"))
            } else {
                Ok(())
            }
        }
    }
}
type RestoredDraft = (
    DisplayTarget,
    RenderPreferences,
    AudioMode,
    AudioRecipe,
    AudioControls,
    OutputOverrides,
    PathBuf,
);
#[derive(Default)]
pub struct Report {
    pub control_completion: Option<(crate::control::Reply, serde_json::Value)>,
    pub save_progress: bool,
    pub save_stop: Option<SaveStop>,
    pub microphone_prompt: Option<(u64, AudioMode, String)>,
    pub running_audio: Option<AudioMode>,
    pub meter_renderer: Option<u64>,
    pub clock_status: Vec<(DisplayTarget, u16, ClockState)>,
    pub clock_only: bool,
    pub wallpaper_profile: Option<WallpaperProfile>,
    pub wallpaper_v3: bool,
    pub playlist: Option<store::Playlist>,
    pub running_outputs: BTreeSet<String>,
    pub audio_output: Option<String>,
    pub id: u64,
    pub text: String,
    pub screensaver: bool,
    pub manual_screensaver: bool,
    pub screensaver_enabled: Option<ScreensaverState>,
    pub restored: Option<RestoredDraft>,
    pub restored_pipes: Option<ConfirmedProfile>,
    pub restored_drop: Option<ConfirmedProfile>,
    pub restored_paperx: Option<ConfirmedProfile>,
    // Saved engine, independent of playback and one-shot draft restoration.
    pub saved_drop: bool,
    pub saved_pipes: bool,
    pub has_saved_wallpaper: bool,
    pub restored_bundle: Option<store::BundleRef>,
    pub restored_brightness: Option<u8>,
    pub restored_beat_clock: Option<store::BeatClockSettings>,
    pub confirmed_apply: Option<u64>,
    pub waiting_apply: Option<u64>,
    pub retry: bool,
    pub playback: Playback,
    pub quiet: Quiet,
    pub quiet_epoch: u64,
    pub quiet_event: bool,
}

// A single-use interruption slot belongs to one transaction (or a standalone
// save). Close and read the last request atomically. Once closed, a late click
// must use the normal inbox.
#[derive(Clone, Default)]
pub struct SaveStop(Arc<AtomicU8>);
impl SaveStop {
    const OPEN: u8 = 0;
    const PAUSE: u8 = 1;
    const QUIET: u8 = 2;
    const CLOSED: u8 = 3;

    pub fn request(&self, quiet: bool) -> bool {
        self.0
            .compare_exchange(
                Self::OPEN,
                if quiet { Self::QUIET } else { Self::PAUSE },
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }
    fn requested(&self) -> bool {
        matches!(self.0.load(Ordering::Acquire), Self::PAUSE | Self::QUIET)
    }
    fn take(&self, closing: bool) -> Option<bool> {
        if !closing && self.0.load(Ordering::Acquire) == Self::OPEN {
            return None;
        }
        match self.0.swap(Self::CLOSED, Ordering::AcqRel) {
            Self::PAUSE => Some(false),
            Self::QUIET => Some(true),
            _ => None,
        }
    }
}
#[derive(Clone)]
struct Candidate {
    profile: ConfirmedProfile,
    independent: Option<Change>,
    expected: Option<SavedProfile>,
    restore: bool,
    initialize_draft: bool,
    apply_id: Option<u64>,
    scene: bool,
}
// Only a reply to the current prompt may enter the confirmed branch.
// Neither a parked candidate nor a profile can carry authorization.
enum Submission {
    Request(Candidate),
    Retry(Candidate),
    Confirmed(Candidate),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ApplyPlan {
    StartOrReplace,
    ShaderTrial,
    ParamsTrial,
    ShaderAndParamsTrial,
    Unchanged,
}
type SaveResult = Result<i64, StoreError>;

fn save_attempt(dir: &Path, gate: &PlaybackGate, c: &Candidate, intent: Intent) -> SaveResult {
    // No store write starts unless the complete witness is durable. Both
    // filesystem operations run on the writer, not the Quiet observer.
    intent.publish(gate.directory()).map_err(|e| {
        io::Error::other(format!("Could not persist playback recovery record: {e}"))
    })?;
    store::save_confirmed(dir, c.expected.as_ref(), &c.profile)
}

struct SaveSettlement<T> {
    result: std::thread::Result<Result<T, StoreError>>,
    revoked: Option<String>,
}

enum ActiveSet {
    Shared(Option<Slot>),
    Independent(BTreeMap<String, Slot>),
}

impl ActiveSet {
    fn shared(&self) -> Option<&OwnedRenderer> {
        match self {
            Self::Shared(Some(slot)) => Some(&slot.renderer),
            _ => None,
        }
    }

    fn shared_mut(&mut self) -> Option<&mut OwnedRenderer> {
        match self {
            Self::Shared(Some(slot)) => Some(&mut slot.renderer),
            _ => None,
        }
    }

    fn named(&self) -> impl Iterator<Item = (&String, &Slot)> {
        match self {
            Self::Independent(slots) => Some(slots),
            _ => None,
        }
        .into_iter()
        .flatten()
    }

    fn named_mut(&mut self) -> Option<&mut BTreeMap<String, Slot>> {
        match self {
            Self::Independent(slots) => Some(slots),
            _ => None,
        }
    }

    fn is_running(&self) -> bool {
        match self {
            Self::Shared(slot) => slot.is_some(),
            Self::Independent(slots) => !slots.is_empty(),
        }
    }
}

pub struct Controller {
    bin: PathBuf,
    pub wallpaper_feed: Option<wire::WallpaperFeed>,
    runtime: PathBuf,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    active: ActiveSet,
    pub topology: independent::Topology,
    disconnected: BTreeSet<String>,
    pending_reconnect: BTreeSet<String>,
    // A name refers to the exact assignment in `saved`, not just an output
    // this controller once used. Adoption revokes any changed assignment.
    authorized_connectors: BTreeSet<String>,
    meter: Demand,
    meter_enabled: Option<Ticket>,
    next_meter_sample: Instant,
    next_clock_sample: Instant,
    last_clock_status: Vec<(DisplayTarget, u16, ClockState)>,
    renderer_matches_saved: bool,
    pub pipes_renderer: Option<PathBuf>,
    pub drop_renderer: Option<PathBuf>,
    pub paperx_renderer: Option<PathBuf>,
    pub performance_port: Arc<AtomicU16>,
    manual_screensaver: screensaver::Manual,
    saved: Option<SavedProfile>,
    restored: Option<RestoredDraft>,
    restored_pipes: Option<ConfirmedProfile>,
    restored_drop: Option<ConfirmedProfile>,
    restored_paperx: Option<ConfirmedProfile>,
    preset_preflight: Option<std::thread::JoinHandle<io::Result<()>>>,
    #[cfg(test)]
    before_preset_metadata: Option<BeforeProfileOperation>,
    #[cfg(test)]
    before_quiet_publication: Option<BeforeProfileOperation>,
    restored_brightness: Option<u8>,
    restored_beat_clock: Option<store::BeatClockSettings>,
    confirmed_apply: Option<u64>,
    waiting: Option<Candidate>,
    microphone_prompt: Option<(u64, Candidate)>,
    recovery: bool,
    retry: bool,
    paused: bool,
    defer_restore: bool,
    quiet: QuietWatch,
    quiet_applied_epoch: u64,
    screensaver_enabled: ScreensaverState,
}
pub fn name(path: &Path) -> &str {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("shader")
}
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    prepare_private_dir(dir, true)
}

pub(crate) fn prepare_private_dir(dir: &Path, create: bool) -> io::Result<()> {
    if !dir.is_absolute() {
        return Err(io::Error::other("profile directory must be absolute"));
    }
    if create && !dir.exists() {
        let parent = dir
            .parent()
            .ok_or_else(|| io::Error::other("missing profile parent"))?;
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(parent)?;
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => File::open(parent)?.sync_all()?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
    }
    validate_profile_directory(&dir.symlink_metadata()?)
}

pub(crate) fn validate_profile_directory(m: &fs::Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no preconditions.
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "profile directory must be a private user-owned directory",
        ));
    }
    Ok(())
}

use crate::screensaver::SNAPSHOT as SCREENSAVER_FILENAME;

fn save_screensaver(dir: &Path, source: &Path) -> Result<String, String> {
    let path = dir.join(SCREENSAVER_FILENAME);
    let prepare_and_publish = || -> io::Result<(File, bool)> {
        let shader = wire::read_library_source(source).map_err(|e| {
            io::Error::other(format!(
                "Cannot read Library file {}: {e}",
                source.display()
            ))
        })?;
        private_dir(dir)?;
        let directory = File::open(dir)?;
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
            Ok(metadata) if !metadata.is_file() => {
                return Err(io::Error::other("destination is not a regular file"));
            }
            Ok(_) => (),
        }
        let mut staging = tempfile::NamedTempFile::with_prefix_in(".screensaver-", dir)?;
        staging.write_all(&shader)?;
        let has_source_key = crate::screensaver::stamp(staging.as_file(), source)?;
        staging.as_file().sync_all()?;
        staging.persist(&path)?;
        Ok((directory, has_source_key))
    };
    let (directory, has_source_key) = prepare_and_publish().map_err(|e| {
        format!(
            "Could not save screensaver to {}: {e}. No replacement made.",
            path.display()
        )
    })?;
    directory.sync_all().map_err(|e| {
        format!("Screensaver replaced at {}, but syncing its directory failed: {e}. The save might not survive a restart.", path.display())
    })?;
    Ok(format!(
        "Saved {} as screensaver. Your desktop idle manager controls when it runs and manages display power.{}",
        name(source),
        if has_source_key {
            ""
        } else {
            " This profile cannot link the Library recommendations; the screensaver will use its display defaults."
        },
    ))
}

impl Controller {
    pub fn new(bin: PathBuf, runtime: PathBuf, dir: PathBuf, stop: Arc<AtomicBool>) -> Self {
        let quiet = QuietWatch::new(&dir);
        let mut controller = Self {
            bin,
            wallpaper_feed: None,
            runtime,
            dir,
            stop,
            active: ActiveSet::Shared(None),
            topology: Default::default(),
            disconnected: BTreeSet::new(),
            pending_reconnect: BTreeSet::new(),
            authorized_connectors: BTreeSet::new(),
            meter: Demand::default(),
            meter_enabled: None,
            next_meter_sample: Instant::now(),
            next_clock_sample: Instant::now(),
            last_clock_status: Vec::new(),
            renderer_matches_saved: false,
            pipes_renderer: None,
            drop_renderer: None,
            paperx_renderer: None,
            performance_port: Default::default(),
            manual_screensaver: Default::default(),
            saved: None,
            restored: None,
            restored_pipes: None,
            restored_drop: None,
            restored_paperx: None,
            preset_preflight: None,
            #[cfg(test)]
            before_preset_metadata: None,
            #[cfg(test)]
            before_quiet_publication: None,
            restored_brightness: None,
            restored_beat_clock: None,
            confirmed_apply: None,
            waiting: None,
            microphone_prompt: None,
            recovery: false,
            retry: false,
            paused: false,
            defer_restore: false,
            quiet,
            quiet_applied_epoch: 0,
            screensaver_enabled: ScreensaverState::default(),
        };
        controller.refresh_screensaver_enabled();
        controller
    }
    pub fn quiet(&self) -> Quiet {
        self.quiet.state
    }
    pub fn meter_demand(&self) -> Demand {
        self.meter.clone()
    }
    fn meter_renderer(&self) -> Option<u64> {
        if self.paused || self.quiet().blocks_playback() {
            return None;
        }
        self.current_audio_owner()?.papertoy()?.meter_identity()
    }
    fn current_audio_owner(&self) -> Option<&OwnedRenderer> {
        self.active
            .shared()
            .into_iter()
            .chain(self.active.named().map(|(_, slot)| &slot.renderer))
            .find(|r| r.audio().is_some_and(|audio| audio != AudioMode::Off))
    }
    fn stop_renderers(&mut self) -> bool {
        let running = self.active.is_running();
        // Independent paperx supervisors can reap concurrently. Start all TERM
        // deadlines before waiting on any one output's producer shutdown.
        if let Some(slots) = self.active.named_mut() {
            for slot in slots.values_mut() {
                if let OwnedRenderer::PaperX(renderer) = &mut slot.renderer {
                    renderer.native.begin_shutdown();
                }
            }
        }
        self.take_renderer();
        let names = self
            .active
            .named()
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in names {
            self.remove_slot(&key);
        }
        running
    }
    fn take_renderer(&mut self) -> Option<OwnedRenderer> {
        self.active.shared()?;
        let enabled = self.meter_enabled.take().is_some();
        if let Some(renderer) = self
            .active
            .shared_mut()
            .and_then(OwnedRenderer::papertoy_mut)
            && let Some(id) = renderer.meter_identity()
        {
            self.meter.retire(id);
            if enabled {
                renderer.disable_meter_on_close();
            }
        }
        self.next_meter_sample = Instant::now();
        match &mut self.active {
            ActiveSet::Shared(slot) => slot.take().map(|slot| slot.renderer),
            ActiveSet::Independent(_) => None,
        }
    }
    fn set_shared_renderer(
        &mut self,
        renderer: OwnedRenderer,
        profile: ConfirmedProfile,
        generation: u64,
    ) {
        debug_assert!(!self.active.is_running());
        self.active = ActiveSet::Shared(Some(Slot {
            renderer,
            applied: profile,
            generation,
            performance: Default::default(),
        }));
    }
    fn meter_ticket(&self) -> Option<Ticket> {
        self.meter_renderer()
            .and_then(|renderer| self.meter.ticket(renderer))
    }
    fn job_touches_meter(&self, job: &Job) -> bool {
        let Some(DisplayTarget::Named(owner)) =
            self.current_audio_owner().map(OwnedRenderer::output)
        else {
            return true;
        };
        if !matches!(self.active, ActiveSet::Independent(_)) {
            return true;
        }
        matches!(
            job.1,
            Action::PerMonitor(_)
                | Action::RemoveAssignment(_)
                | Action::Apply(..)
                | Action::ApplyDrop(_)
                | Action::ApplyPaperX(_)
                | Action::ApplyPipes(_)
                | Action::ApplyScene(_)
                | Action::PlaylistNext(..)
                | Action::MoveAudio(_)
                | Action::ConfirmMicrophone(_)
                | Action::Resume
                | Action::ResumeFromQuiet
                | Action::ExitQuietThen(_)
                | Action::Retry
                | Action::Control(..)
        ) && !Self::keeps_monitor_meter(&job.1, owner)
    }
    pub(crate) fn keeps_monitor_meter(action: &Action, owner: &str) -> bool {
        match action {
            Action::PerMonitor(action) => match action.as_ref() {
                Action::Apply(_, DisplayTarget::Named(target), _, audio, ..) => {
                    target != owner && *audio == AudioMode::Off
                }
                Action::ApplyPipes(p) | Action::ApplyDrop(p) | Action::ApplyPaperX(p) => {
                    matches!(&p.selected_output, DisplayTarget::Named(target) if target != owner)
                        && p.engine.audio_mode() == AudioMode::Off
                }
                _ => false,
            },
            Action::RemoveAssignment(target) => target != owner,
            _ => false,
        }
    }
    fn meter_wait(&self) -> Duration {
        if self.meter_clock_pending() {
            return QUIET_POLL;
        }
        let desired = self.meter_ticket();
        if self.meter_enabled.is_some() && self.meter_enabled != desired {
            return Duration::ZERO;
        }
        if desired.is_some() {
            return self
                .next_meter_sample
                .saturating_duration_since(Instant::now())
                .min(METER_REVOCATION_POLL);
        }
        QUIET_POLL
    }
    fn meter_exchange(
        &mut self,
        op: MeterOp,
        inbox: &mut Inbox,
    ) -> Result<Option<MeterReply>, String> {
        let mut current = telemetry_guard(&mut self.quiet, &self.dir, inbox);
        let renderer = match &mut self.active {
            ActiveSet::Shared(slot) => slot.as_mut().map(|s| &mut s.renderer),
            ActiveSet::Independent(slots) => slots
                .values_mut()
                .map(|s| &mut s.renderer)
                .find(|r| r.papertoy().and_then(Renderer::meter_identity).is_some()),
        }
        .and_then(OwnedRenderer::papertoy_mut)
        .unwrap();
        let reply = renderer.meter(op, &mut current);
        drop(current);
        if reply
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted)
        {
            if renderer.meter_aborted() {
                // The pipe is closed and the group has already been killed.
                // Keep ownership until the stop action settles so Pause still
                // sees the renderer and Quiet records a paused wallpaper.
                self.meter.retire(renderer.meter_identity().unwrap());
                self.meter_enabled = None;
            }
            return Ok(None);
        }
        match reply {
            Ok(MeterReply::OutputLost) => Err(self.meter_loss("Output lost")),
            Ok(reply) => Ok(Some(reply)),
            Err(e) => Err(self.meter_loss(&e.to_string())),
        }
    }
    fn disable_meter(&mut self, inbox: &mut Inbox) -> Result<(), String> {
        if self.meter_enabled.is_some() && self.meter_exchange(MeterOp::Disable, inbox)?.is_some() {
            self.meter_enabled = None;
        }
        Ok(())
    }
    fn meter_clock_pending(&self) -> bool {
        self.current_audio_owner()
            .and_then(OwnedRenderer::papertoy)
            .is_some_and(Renderer::clock_pending)
    }

    fn idle_meter(&mut self, inbox: &mut Inbox) -> Option<(String, bool)> {
        if self.stop.load(Ordering::Acquire) || self.meter_clock_pending() {
            return None;
        }
        let ticket = self.meter_ticket();
        let now = Instant::now();
        let op = if self.meter_enabled.is_some() && self.meter_enabled != ticket {
            MeterOp::Disable
        } else if ticket.is_none() || now < self.next_meter_sample {
            return None;
        } else if self.meter_enabled.is_none() {
            MeterOp::Enable
        } else {
            self.next_meter_sample = now + METER_INTERVAL;
            MeterOp::Sample
        };
        if let Some(text) = self.refresh_quiet() {
            return Some((text, true));
        }
        if op != MeterOp::Disable && ticket != self.meter_ticket() {
            return None;
        }
        let reply = self.meter_exchange(op, inbox);
        if let Some(text) = self.refresh_quiet() {
            return Some((text, true));
        }
        match reply {
            Ok(None) => (),
            Ok(Some(reply)) => match reply {
                MeterReply::Ack => {
                    self.meter_enabled = if op == MeterOp::Enable { ticket } else { None }
                }
                MeterReply::Data([_, bass, mid, treble, kick, ..]) => {
                    self.meter
                        .publish(ticket.unwrap(), [bass, mid, treble, kick]);
                }
                MeterReply::Unavailable => {
                    self.meter.publish(ticket.unwrap(), [0; 4]);
                    // Unavailable is not a broken pipe. Disable now, and probe
                    // again on the next cadence while visible so capture can recover.
                    let disabled = self.disable_meter(inbox);
                    if let Some(text) = self.reconcile_quiet() {
                        return Some((text, true));
                    }
                    if let Err(text) = disabled {
                        return Some((text, false));
                    }
                }
                MeterReply::OutputLost => unreachable!("meter_exchange handles output loss"),
            },
            Err(text) => return Some((text, false)),
        }
        None
    }

    fn clock_status(&self) -> Vec<(DisplayTarget, u16, ClockState)> {
        self.active
            .shared()
            .into_iter()
            .chain(self.active.named().map(|(_, slot)| &slot.renderer))
            .filter_map(OwnedRenderer::papertoy)
            .filter(|renderer| renderer.beat_clock.enabled)
            .map(|renderer| {
                (
                    renderer.output.clone(),
                    renderer.beat_clock.port,
                    renderer.clock_report(),
                )
            })
            .collect()
    }

    fn idle_clock(&mut self, id: u64) -> Option<Report> {
        if self.quiet().blocks_playback() || Instant::now() < self.next_clock_sample {
            return None;
        }
        self.next_clock_sample = Instant::now() + CLOCK_INTERVAL;
        let sample = |slot: &mut Slot| {
            if let Some(renderer) = slot.renderer.papertoy_mut() {
                // Clock telemetry is optional. The ordinary output/exit watch
                // validates and drains the correlated reply and handles real loss.
                let _ = renderer.queue_clock();
            }
        };
        match &mut self.active {
            ActiveSet::Shared(slot) => slot.iter_mut().for_each(sample),
            ActiveSet::Independent(slots) => slots.values_mut().for_each(sample),
        }
        let current = self.clock_status();
        if current == self.last_clock_status {
            return None;
        }
        self.last_clock_status = current.clone();
        Some(Report {
            id,
            clock_only: true,
            clock_status: current,
            quiet_epoch: self.quiet.epoch,
            ..Default::default()
        })
    }
    pub fn manual_screensaver(&self) -> screensaver::Manual {
        self.manual_screensaver.clone()
    }
    pub fn screensaver_enabled(&self) -> ScreensaverState {
        self.screensaver_enabled
    }
    fn refresh_screensaver_enabled(&mut self) -> bool {
        let state = match screensaver::enabled(&self.dir) {
            Ok(true) => ScreensaverState::Enabled,
            Ok(false) => ScreensaverState::Disabled,
            Err(e) => {
                if self.screensaver_enabled != ScreensaverState::Unavailable {
                    eprintln!(
                        "Papertoy: Cannot read screensaver state in {}: {e}",
                        self.dir.display()
                    );
                }
                ScreensaverState::Unavailable
            }
        };
        std::mem::replace(&mut self.screensaver_enabled, state) != state
    }
    fn set_screensaver_enabled(&mut self, enabled: bool) -> Result<String, String> {
        let result = screensaver::set_enabled(&self.dir, enabled);
        self.refresh_screensaver_enabled();
        result.map_err(|e| format!("Could not save screensaver state: {e}."))?;
        if self.screensaver_enabled == ScreensaverState::Unavailable
            || self.screensaver_enabled.is_enabled() != enabled
        {
            return Err("Screensaver state changed. Check the status and try again.".into());
        }
        // The toggle's status caption already describes the new state.
        Ok(String::new())
    }
    fn read_profile(&self) -> Result<Option<SavedProfile>, StoreError> {
        match prepare_private_dir(&self.dir, !self.defer_restore) {
            Ok(()) => store::load(&self.dir),
            Err(e) if self.defer_restore && e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn needs_inspection(&mut self, why: impl std::fmt::Display) -> String {
        self.recovery = true;
        self.retry = true;
        self.defer_restore = true;
        self.waiting = None;
        self.microphone_prompt = None;
        self.pending_reconnect.clear();
        self.disconnected.clear();
        if !self.active.is_running() && self.saved.is_some() {
            self.paused = true;
        }
        format!(
            "Recovery needed at {}: {why}. Inspect the file, then Retry without starting playback.",
            self.dir.join(store::PROFILE_FILENAME).display()
        )
    }
    fn blocked_by_witness(&mut self, why: impl std::fmt::Display) -> String {
        // A rejected witness revokes our own playback. Ordinary I/O failure
        // without a witness does not revoke a renderer already authorized.
        if self.stop_renderers() && self.saved.is_some() {
            self.paused = true;
        }
        self.needs_inspection(why)
    }
    fn read_witness(&mut self, dir: &File) -> Result<Option<Intent>, String> {
        recovery::read(dir).map_err(|e| self.blocked_by_witness(e))
    }
    fn read_checked_profile(
        &mut self,
        witness: Option<Intent>,
    ) -> Result<Option<SavedProfile>, String> {
        self.read_profile()
            .and_then(|saved| {
                if let Some(intent) = witness {
                    intent.check(saved.as_ref())?;
                }
                if let Some(profile) = saved.as_ref().and_then(|record| record.profile.single())
                    && matches!(profile.engine, store::Engine::PaperToy { .. })
                {
                    wire::shader(profile).map_err(io::Error::other)?;
                }
                Ok(saved)
            })
            .map_err(|e| {
                if witness.is_some() {
                    self.blocked_by_witness(e)
                } else {
                    self.needs_inspection(e)
                }
            })
    }
    fn load(&mut self) -> Result<Option<SavedProfile>, String> {
        let witness =
            match crate::quiet::open_profile(&self.dir).map_err(|e| self.needs_inspection(e))? {
                Some(dir) => self.read_witness(&dir)?,
                None => None,
            };
        let saved = self.read_checked_profile(witness)?;
        self.adopt_saved(saved.clone());
        self.recovery = false;
        Ok(saved)
    }
    fn set_draft(&mut self, profile: &ConfirmedProfile) -> Result<Option<u8>, String> {
        if matches!(profile.engine, store::Engine::PaperX { .. }) {
            self.restored_paperx = Some(profile.clone());
            return Ok(None);
        }
        if matches!(profile.engine, store::Engine::Drop { .. }) {
            if self.drop_renderer.is_some() {
                self.restored_drop = Some(profile.clone());
            }
            return Ok(None);
        }
        if matches!(profile.engine, store::Engine::Pipes { .. }) {
            if self.pipes_renderer.is_some() {
                self.restored_pipes = Some(profile.clone());
            }
            return Ok(None);
        }
        let shader = wire::shader(profile)?;
        self.restored_beat_clock = Some(shader.beat_clock);
        self.restored = Some((
            profile.selected_output.clone(),
            profile.render,
            shader.audio,
            shader.recipe,
            shader.audio_controls,
            profile.overrides.clone(),
            PathBuf::from(shader.shader_path),
        ));
        Ok(Some(shader.brightness))
    }
    fn load_draft(&mut self) -> Result<String, String> {
        let saved = self.load()?;
        self.retry = false;
        if matches!(
            saved.as_ref().map(|saved| &saved.profile),
            Some(WallpaperProfile::Independent { .. })
        ) && !self.active.is_running()
        {
            self.paused = true;
        }
        if let Some(profile) = saved.as_ref().and_then(|record| record.profile.single()) {
            self.restored_brightness = self.set_draft(profile)?;
        }
        let saved_drop = saved
            .as_ref()
            .and_then(|s| s.profile.single())
            .and_then(|p| crate::drop::settings(&p.engine).ok());
        if self.restored_paperx.is_some() && self.paperx_renderer.is_none() {
            return Ok(crate::paperx::MISSING.into());
        }
        if saved_drop.is_some() && self.drop_renderer.is_none() {
            return Ok(if self.quiet().blocks_playback() {
                format!("{} {}", self.quiet().status(), crate::drop::MISSING)
            } else {
                crate::drop::MISSING.into()
            });
        }
        if self.quiet().blocks_playback() {
            Ok(self.quiet().status().into())
        } else if self.active.is_running() {
            Ok("Saved wallpaper inspected. Running wallpaper is unchanged.".into())
        } else if self
            .restored
            .as_ref()
            .is_some_and(|draft| draft.2.uses_microphone())
        {
            Ok("Saved wallpaper requests microphone capture. Open Settings and confirm before starting playback.".into())
        } else if self.pipes_renderer.is_none()
            && saved
                .as_ref()
                .and_then(|s| s.profile.single())
                .is_some_and(|p| matches!(p.engine, store::Engine::Pipes { .. }))
        {
            Ok(crate::pipes::MISSING.into())
        } else if saved
            .as_ref()
            .and_then(|s| s.profile.single())
            .is_some_and(|p| {
                matches!(p.engine, store::Engine::Pipes { .. })
                    && p.engine.audio_mode().uses_microphone()
            })
        {
            Ok("Saved 3D Pipes wallpaper requests microphone capture. Confirm before starting playback.".into())
        } else if let Some(settings) = saved_drop {
            if settings.audio.uses_microphone() {
                Ok("Saved MilkDrop wallpaper requests microphone capture. Confirm before starting playback.".into())
            } else if self.paused {
                Ok("Paused. Use Resume wallpaper to start the saved wallpaper.".into())
            } else {
                Ok("Idle. Use Apply wallpaper to start the saved MilkDrop wallpaper.".into())
            }
        } else if self.paused && saved.is_some() {
            Ok("Paused. Use Resume wallpaper to start the saved wallpaper.".into())
        } else if saved.is_some() {
            Ok("Idle. Use Apply wallpaper to start the saved wallpaper.".into())
        } else {
            Ok("Idle. Choose a shader and apply it.".into())
        }
    }
    fn reconcile_quiet(&mut self) -> Option<String> {
        if self.quiet.epoch == self.quiet_applied_epoch {
            return None;
        }
        self.quiet_applied_epoch = self.quiet.epoch;
        self.manual_screensaver.stop();
        self.microphone_prompt = None;
        // A different Off record can mean we missed a whole On/Off cycle.
        // Don't keep an old renderer or allow Retry to replay anything parked.
        if self.stop_renderers() && self.saved.is_some() {
            self.paused = true;
        }
        self.waiting = None;
        self.retry = self.quiet() == Quiet::Off && self.recovery;
        self.defer_restore = true;
        Some(
            match self.quiet() {
                Quiet::On => "Quiet mode is on. Wallpaper and automatic previews are stopped.",
                Quiet::Off => {
                    "Quiet mode is off. Wallpaper and previews will not restart automatically."
                }
                Quiet::Unavailable => {
                    "Quiet mode status is unavailable. Wallpaper and automatic previews are stopped."
                }
            }
            .into(),
        )
    }
    fn refresh_quiet(&mut self) -> Option<String> {
        self.quiet.refresh(&self.dir, true);
        self.reconcile_quiet()
    }
    fn start_screensaver_now(&self, action: Action, quiet_epoch: u64) -> Result<String, String> {
        if self.quiet().blocks_playback() {
            return Err(screensaver::MANUAL_QUIET_NOTICE.into());
        }
        if self.stop.load(Ordering::Acquire) {
            return Err("Quitting; screensaver not started.".into());
        }
        if quiet_epoch != self.quiet.epoch {
            return Err("Quiet mode changed. Start the screensaver again when ready.".into());
        }
        match action {
            Action::StartScreensaverNow(outputs) => {
                self.manual_screensaver.start(&self.bin, &self.dir, outputs)
            }
            Action::StartPaperXScreensaver(engine) => self.manual_screensaver.start_paperx(
                self.paperx_renderer
                    .as_deref()
                    .ok_or(crate::paperx::MISSING)?,
                &self.dir,
                &engine,
            ),
            _ => unreachable!(),
        }
    }
    fn set_quiet(&mut self, enabled: bool) -> Result<String, String> {
        if self.quiet() == Quiet::Unavailable {
            return Err(self.quiet().status().into());
        }
        let expected = crate::quiet::Snapshot {
            enabled: self.quiet() == Quiet::On,
            identity: self.quiet.identity,
        };
        #[cfg(test)]
        if let Some(before) = self.before_quiet_publication.take() {
            before(&self.dir);
        }
        self.set_quiet_with(enabled, |dir, enabled| {
            crate::quiet::set_enabled_if_current(dir, enabled, expected)
        })
    }
    fn set_quiet_with(
        &mut self,
        enabled: bool,
        persist: impl FnOnce(&Path, bool) -> io::Result<crate::quiet::PinnedSnapshot>,
    ) -> Result<String, String> {
        let result = persist(&self.dir, enabled);
        // A directory sync can fail after publication, in either direction.
        let change = self.refresh_quiet();
        let (published, _pin) = result
            .map_err(|e| format!("Could not save Quiet mode: {e}. {}", self.quiet().status()))?;
        if self.quiet() != if enabled { Quiet::On } else { Quiet::Off }
            || self.quiet.identity != published.identity
        {
            return Err(format!(
                "Could not confirm Quiet mode. {}",
                self.quiet().status()
            ));
        }
        Ok(change.unwrap_or_else(|| self.quiet().status().into()))
    }
    fn restore(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        required: bool,
        initialize_draft: bool,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        let saved = self.load()?;
        self.waiting = None;
        self.retry = false;
        let Some(saved) = saved else {
            self.paused = false;
            self.stop_renderers();
            if required {
                return Err(
                    "No saved wallpaper. Choose a shader and Apply wallpaper first.".into(),
                );
            }
            return Ok("Idle. Choose a shader and apply it.".into());
        };
        self.restore_snapshot(gate, id, saved, initialize_draft, emit)
    }
    fn restore_snapshot(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        saved: SavedProfile,
        initialize_draft: bool,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        // Preserve the saved connector/overrides in the editor even when a
        // disconnected output cannot start. Brightness is reported on READY.
        if let WallpaperProfile::Independent { .. } = &saved.profile {
            let request = self.independent_candidate(saved.profile.clone(), true, None)?;
            return self.submit(gate, id, Submission::Request(request), emit);
        }
        let profile = saved
            .profile
            .single()
            .expect("single renderer record")
            .clone();
        if initialize_draft {
            self.set_draft(&profile)?;
        }
        self.submit(
            gate,
            id,
            Submission::Request(Candidate {
                expected: Some(saved.clone()),
                profile,
                independent: None,
                restore: true,
                initialize_draft,
                apply_id: None,
                scene: false,
            }),
            emit,
        )
    }
    fn restore_previous(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        // Never adopt a peer's record during automatic fallback. Unlike an
        // explicit Resume, this request can only replay our previous snapshot.
        // Keep the gate for both the comparison and the subsequent launch.
        let witness = self.read_witness(gate.directory())?;
        let actual = self.read_checked_profile(witness)?;
        let Some(previous) = self.saved.clone().filter(|previous| {
            Some(previous) == actual.as_ref()
                && match &previous.profile {
                    WallpaperProfile::Independent { .. } => !self.authorized_connectors.is_empty(),
                    _ => self.renderer_matches_saved,
                }
        }) else {
            return Err(
                self.needs_inspection("The saved wallpaper changed; no wallpaper was restarted")
            );
        };
        self.waiting = None;
        self.retry = false;
        if matches!(previous.profile, WallpaperProfile::Independent { .. }) {
            return self.restore_authorized_independent(gate, id, previous.profile, emit);
        }
        if let Some(profile) = previous.profile.single()
            && profile.engine.audio_mode().uses_microphone()
            && matches!(
                profile.engine,
                store::Engine::Drop { .. }
                    | store::Engine::Pipes { .. }
                    | store::Engine::PaperX { .. }
            )
        {
            self.paused = true;
            self.retry = false;
            let title = match profile.engine {
                store::Engine::Drop { .. } => "MilkDrop",
                store::Engine::Pipes { .. } => "3D Pipes",
                store::Engine::PaperX { .. } => crate::paperx::TITLE,
                _ => unreachable!(),
            };
            return Err(format!(
                "Previous {title} wallpaper uses the microphone. Resume and confirm to start it again."
            ));
        }
        self.restore_snapshot(gate, id, previous, false, emit)
    }
    #[cfg(test)]
    fn work(&mut self, job: Job) -> Result<String, String> {
        self.work_reporting(job, &mut |_| {})
    }
    fn playback_gate(&self) -> Result<Arc<PlaybackGate>, String> {
        PlaybackGate::acquire(&self.dir).map(Arc::new).map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                "Another wallpaper transaction is in progress for this profile. Try again after it finishes.".into()
            } else {
                format!("Cannot lock wallpaper playback for this profile: {e}.")
            }
        })
    }
    fn work_reporting(
        &mut self,
        Job(id, action, quiet_epoch): Job,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        self.refresh_quiet();
        self.poll_independent_loss();
        if let Action::Control(action, monitor, reply) = action {
            let result = self.work_control(id, *action, monitor, quiet_epoch, emit);
            let value = match &result {
                Ok(message) => serde_json::json!({"ok": true, "message": message}),
                Err(e) if e == crate::control::MIC_MESSAGE => crate::control::mic(),
                Err(e) if e == "Quiet mode is on." => crate::control::error("QuietOn", e),
                Err(e) if e == "Quiet mode is unavailable." => {
                    crate::control::error("QuietUnavailable", e)
                }
                Err(e) => crate::control::error("CommandFailed", e),
            };
            // Apply the final state in the UI before acknowledging the request.
            let text = result.clone().unwrap_or_else(|e| e);
            let mut report = self.report(id, text, false);
            report.control_completion = Some((reply, value));
            emit(report);
            return result;
        }
        if let Action::DropLive(target, action) = action {
            if self.quiet().blocks_playback() || self.quiet.epoch != quiet_epoch {
                return Err(
                    "Live controls require running MilkDrop wallpaper outside Quiet mode.".into(),
                );
            }
            let slot = match (&mut self.active, target) {
                (ActiveSet::Shared(slot), None) => slot.as_mut(),
                (ActiveSet::Independent(slots), Some(key)) => slots.get_mut(&key),
                _ => None,
            };
            if let Some(OwnedRenderer::Drop(renderer)) = slot.map(|slot| &mut slot.renderer) {
                let mut current = self.quiet.guard(&self.dir);
                return renderer.live_action(action, || {
                    if self.stop.load(Ordering::Acquire) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    current()
                });
            }
            return Err("No running MilkDrop wallpaper on this target.".into());
        }
        let prompt = self.microphone_prompt.take();
        let action = match action {
            Action::ExitQuietThen(inner) => {
                self.check_apply_policy(Some(quiet_epoch))?;
                if !inner.can_exit_quiet() {
                    return Err("Only an explicit wallpaper Apply can exit Quiet mode here.".into());
                }
                let gate = self.playback_gate()?;
                let candidate = self.prepare_apply(&gate, id, *inner, emit)?;
                let mut quiet_exit = Some(quiet_epoch);
                let result = self.submit_with_quiet_exit(
                    &gate,
                    id,
                    Submission::Request(candidate),
                    emit,
                    &mut quiet_exit,
                );
                return result.map_err(|why| {
                    if quiet_exit.is_some() {
                        return why;
                    }
                    self.refresh_quiet();
                    if self.quiet() == Quiet::Off {
                        format!("Quiet mode is now off. {why}")
                    } else {
                        format!(
                            "Quiet mode was turned off for Apply. {} {why}",
                            self.quiet().status()
                        )
                    }
                });
            }
            action => action,
        };
        let stale = quiet_epoch != self.quiet.epoch;
        if self.quiet().blocks_playback() || stale {
            match action {
                #[cfg(test)]
                Action::Restore | Action::LoginRestore => {
                    self.defer_restore = true;
                    return self.load_draft();
                }
                _ if action.is_apply_submission()
                    || matches!(
                        action,
                        Action::Resume | Action::Retry | Action::ConfirmMicrophone(_)
                    ) =>
                {
                    return Err(match self.quiet() {
                        Quiet::Off => "Quiet mode changed. Start wallpaper again when ready.",
                        Quiet::Unavailable => {
                            "Cannot check Quiet mode. Check the profile directory before starting wallpaper."
                        }
                        _ => "Turn off Quiet mode before starting wallpaper.",
                    }
                    .into());
                }
                _ => (),
            }
        }
        if stale && matches!(action, Action::SetQuiet(_) | Action::ResumeFromQuiet) {
            return Err(format!(
                "Quiet mode changed. {} Try again.",
                self.quiet().status()
            ));
        }
        match action {
            Action::DropLive(..) => unreachable!("handled before wallpaper transactions"),
            Action::PerformanceKnobs(..) => {
                Err("Performance controls require the control policy.".into())
            }
            Action::Control(..) => unreachable!("handled before wallpaper transactions"),
            #[cfg(test)]
            Action::Restore => self.restore(&self.playback_gate()?, id, false, true, emit),
            #[cfg(test)]
            Action::LoginRestore => self.restore(&self.playback_gate()?, id, true, true, emit),
            Action::LoadDraft => {
                self.defer_restore = true;
                self.load_draft()
            }
            Action::CancelMicrophone => {
                Ok("Microphone request cancelled. Playback unchanged.".into())
            }
            Action::ConfirmMicrophone(request) => {
                let (_, candidate) = prompt
                    .filter(|(token, _)| *token == request)
                    .ok_or("Microphone confirmation expired. Start again.")?;
                let gate = self.playback_gate()?;
                let witness = self.read_witness(gate.directory())?;
                if self.read_checked_profile(witness)? != candidate.expected {
                    return Err(self.needs_inspection(
                        "Saved wallpaper changed before microphone confirmation",
                    ));
                }
                self.submit(&gate, id, Submission::Confirmed(candidate), emit)
            }
            Action::Pause => {
                let stopped = self.stop_renderers();
                let parked = self.waiting.take().is_some() || prompt.is_some();
                if !stopped
                    && !parked
                    && !matches!(
                        self.saved.as_ref().map(|s| &s.profile),
                        Some(WallpaperProfile::Independent { .. })
                    )
                {
                    return Err("No running wallpaper to pause.".into());
                }
                self.paused = true;
                self.waiting = None;
                self.retry = false;
                Ok("Paused. Resume uses the saved wallpaper; your draft is unchanged.".into())
            }
            Action::SetQuiet(enabled) => self.set_quiet(enabled),
            Action::ExitQuietThen(_) => unreachable!("only Apply actions can be wrapped"),
            Action::StartScreensaverNow(_) | Action::StartPaperXScreensaver(_) => {
                unreachable!("handled without touching wallpaper state")
            }
            Action::Resume | Action::ResumeFromQuiet => {
                let exit_quiet = matches!(action, Action::ResumeFromQuiet);
                if exit_quiet && (self.quiet() != Quiet::On || self.saved.is_none()) {
                    return Err(format!(
                        "{} Cannot resume from Quiet mode.",
                        self.quiet().status()
                    ));
                }
                let gate = self.playback_gate()?;
                if self.recovery && self.defer_restore {
                    return Err(
                        "Inspect the saved profile, then Retry to reload it before resuming."
                            .into(),
                    );
                }
                if exit_quiet {
                    // Do not act on an intent from an earlier Quiet cycle.
                    self.refresh_quiet();
                    if self.quiet.epoch != quiet_epoch {
                        return Err("Quiet mode changed. Choose whether to resume again.".into());
                    }
                    self.set_quiet(false)?;
                }
                self.defer_restore = false;
                self.restore(&gate, id, true, false, emit)
            }
            Action::Retry => {
                if self.waiting.is_some() {
                    let gate = self.playback_gate()?;
                    let witness = self.read_witness(gate.directory())?;
                    let c = self.waiting.take().unwrap();
                    let actual = if witness.is_some() {
                        Ok(self.read_checked_profile(witness)?)
                    } else {
                        self.read_profile()
                    };
                    match actual {
                        Ok(actual) if actual == c.expected => {
                            self.submit(&gate, id, Submission::Retry(c), emit)
                        }
                        Ok(_) if witness.is_some() || c.independent.is_some() => Err(self
                            .needs_inspection(
                                "The saved wallpaper changed. Pending wallpaper was discarded",
                            )),
                        Ok(_) => {
                            self.recovery = true;
                            self.retry = true;
                            Err("The saved wallpaper changed. Pending wallpaper was discarded. Retry to reload the saved profile.".into())
                        }
                        Err(StoreError::Busy) => {
                            self.waiting = Some(c);
                            Err("The profile directory is busy. Retry when it is available.".into())
                        }
                        Err(e) => Err(self.needs_inspection(format!(
                            "Cannot check the saved wallpaper: {e}. Pending wallpaper was discarded"
                        ))),
                    }
                } else if self.defer_restore {
                    self.load_draft()
                } else {
                    self.restore(&self.playback_gate()?, id, false, true, emit)
                }
            }
            Action::UseAsScreensaver(path) => save_screensaver(&self.dir, &path),
            Action::SetScreensaverEnabled(enabled) => self.set_screensaver_enabled(enabled),
            Action::PlaylistNext(action, automatic) => {
                if !playlist_playing(self.quiet(), self.active.is_running() && !self.paused) {
                    return Err("Playlist needs active wallpaper and Quiet mode off.".into());
                }
                let action = *action;
                let microphone = match &action {
                    Action::ApplyScene(wallpaper) => playlist_microphone(wallpaper),
                    Action::Apply(_, _, _, audio, ..) => audio.uses_microphone(),
                    Action::PerMonitor(inner) => match **inner {
                        Action::Apply(_, _, _, audio, ..) => audio.uses_microphone(),
                        _ => return Err("Invalid playlist item.".into()),
                    },
                    _ => return Err("Invalid playlist item.".into()),
                };
                if automatic && microphone {
                    return Err("Playlist skipped an item that requires microphone capture.".into());
                }
                let gate = self.playback_gate()?;
                let candidate = self.prepare_apply(&gate, id, action, emit)?;
                self.check_quiet_transaction()?;
                if automatic
                    && candidate
                        .independent
                        .as_ref()
                        .is_some_and(Change::uses_microphone)
                {
                    return Err(
                        "Playlist skipped a configuration that includes microphone capture.".into(),
                    );
                }
                // A manual favorite follows the same rule as a tray Scene,
                // even if the current renderer could reuse its capture stream.
                if microphone && !candidate.scene {
                    self.microphone_prompt = Some((id, candidate));
                    return Err(
                        "Open Settings to confirm microphone capture for this wallpaper.".into(),
                    );
                }
                self.submit(&gate, id, Submission::Request(candidate), emit)
            }
            Action::CopyShared | Action::RemoveAssignment(_) | Action::MoveAudio(_) => {
                let gate = self.playback_gate()?;
                self.edit_assignments(&gate, id, action, emit)
            }
            action if action.can_exit_quiet() => {
                let gate = self.playback_gate()?;
                let candidate = self.prepare_apply(&gate, id, action, emit)?;
                self.defer_restore = false;
                self.submit(&gate, id, Submission::Request(candidate), emit)
            }
            _ => Err("Invalid per-monitor action.".into()),
        }
    }

    fn work_control(
        &mut self,
        id: u64,
        action: Action,
        monitor: Option<String>,
        epoch: u64,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        if !matches!(action, Action::Pause) {
            match self.quiet() {
                Quiet::On => return Err("Quiet mode is on.".into()),
                Quiet::Unavailable => return Err("Quiet mode is unavailable.".into()),
                Quiet::Off if self.quiet.epoch != epoch => {
                    return Err("Quiet mode changed. Try again.".into());
                }
                Quiet::Off => self.check_quiet_transaction()?,
            }
        }
        match action {
            Action::Pause if monitor.is_some() => {
                let target = monitor.unwrap();
                if self
                    .active
                    .shared()
                    .is_some_and(|r| r.output() == &DisplayTarget::Named(target.clone()))
                {
                    self.work_reporting(Job(id, Action::Pause, epoch), emit)
                } else {
                    self.pause_connector(&target)
                }
            }
            Action::Pause | Action::DropLive(..) => {
                self.work_reporting(Job(id, action, epoch), emit)
            }
            Action::PerformanceKnobs(target, knobs) => self.performance_knobs(target, knobs),
            Action::Resume => {
                let gate = self.playback_gate()?;
                if self.recovery && self.defer_restore {
                    return Err("Inspect the saved profile, then Retry before resuming.".into());
                }
                let saved = self.load()?.ok_or("No saved wallpaper.")?;
                if let WallpaperProfile::Independent { assignments, .. } = &saved.profile {
                    if let Some(target) = monitor {
                        return self.resume_connector(&gate, id, saved.profile, &target, emit);
                    }
                    let mut needs_restore = false;
                    for (key, assignment) in assignments {
                        if !self.keeps_connector(key, &assignment.launch(key)) {
                            if assignment.engine.audio_mode().uses_microphone() {
                                return Err(crate::control::MIC_MESSAGE.into());
                            }
                            needs_restore = true;
                        }
                    }
                    if !needs_restore {
                        return Ok("Wallpaper is already running.".into());
                    }
                } else {
                    let profile = saved.profile.single().unwrap();
                    let slot = match &self.active {
                        ActiveSet::Shared(slot) => slot.as_ref(),
                        ActiveSet::Independent(_) => None,
                    };
                    if let Some(target) = monitor
                        && profile.selected_output != DisplayTarget::Named(target)
                        && !(profile.selected_output == DisplayTarget::All
                            && slot.is_some_and(|slot| {
                                slot.applied.selected_output == DisplayTarget::All
                            }))
                    {
                        return Err("Shared wallpaper can only be resumed as a whole.".into());
                    }
                    if slot.is_some_and(|slot| slot.keeps_confirmed(profile)) {
                        return Ok("Wallpaper is already running.".into());
                    }
                    if profile.engine.audio_mode().uses_microphone() {
                        return Err(crate::control::MIC_MESSAGE.into());
                    }
                }
                self.waiting = None;
                self.retry = false;
                self.defer_restore = false;
                self.restore_snapshot(&gate, id, saved, false, emit)
            }
            Action::ApplyScene(..) | Action::PlaylistNext(..) => {
                let (action, playlist) = match action {
                    Action::PlaylistNext(action, _) => (*action, true),
                    action => (action, false),
                };
                if playlist
                    && !playlist_playing(self.quiet(), self.active.is_running() && !self.paused)
                {
                    return Err("Playlist needs active wallpaper and Quiet mode off.".into());
                }
                let gate = self.playback_gate()?;
                let candidate =
                    if let (Action::ApplyScene(scene), Some(target)) = (&action, monitor) {
                        self.prepare_connector_scene(id, scene, &target)?
                    } else {
                        self.prepare_apply(&gate, id, action, emit)?
                    };
                if candidate.profile.engine.audio_mode().uses_microphone()
                    || candidate
                        .independent
                        .as_ref()
                        .is_some_and(Change::uses_microphone)
                {
                    return Err(crate::control::MIC_MESSAGE.into());
                }
                self.submit(&gate, id, Submission::Request(candidate), emit)
            }
            _ => Err("Unsupported control action.".into()),
        }
    }

    fn performance_knobs(
        &mut self,
        target: Option<String>,
        knobs: crate::performance::Knobs,
    ) -> Result<String, String> {
        use crate::performance::Knob;
        let slot = match (&mut self.active, target) {
            (ActiveSet::Shared(slot), None) => slot.as_mut(),
            (ActiveSet::Independent(slots), Some(key)) => slots.get_mut(&key),
            _ => None,
        }
        .ok_or("No running wallpaper for performance controls.")?;
        let mut current = self.quiet.guard(&self.dir);
        let mut guard = || {
            if self.stop.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            current()
        };
        if let OwnedRenderer::Drop(renderer) = &mut slot.renderer {
            renderer
                .performance_knobs(knobs, &mut guard)
                .map_err(|e| e.to_string())?;
        } else {
            let mut next = slot.performance_profile()?.clone();
            for (knob, value) in knobs {
                match (&mut next.engine, knob) {
                    (store::Engine::PaperX { settings }, Knob::Xpulse) => {
                        settings.beat_pulse = value
                    }
                    (store::Engine::PaperX { settings }, Knob::Xglow) => settings.beat_glow = value,
                    (store::Engine::PaperX { settings }, Knob::Xvignette) => {
                        settings.vignette = value
                    }
                    (store::Engine::Pipes { pulse, .. }, Knob::PipesPulse) => {
                        *pulse =
                            store::DropNumber::try_from(f64::from(value)).map_err(str::to_owned)?
                    }
                    (store::Engine::Pipes { speed, .. }, Knob::PipesSpeed) => {
                        *speed = Some(
                            store::DropNumber::try_from(f64::from(value)).map_err(str::to_owned)?,
                        )
                    }
                    _ => return Err("No matching running engine for performance controls.".into()),
                }
            }
            next.validate().map_err(str::to_owned)?;
            slot.update_performance(next, guard)?;
        }
        Ok("Performance controls updated. Saved wallpaper is unchanged.".into())
    }

    fn install_bundle(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        emit: &mut dyn FnMut(Report),
        source: Vec<u8>,
    ) -> Result<store::BundleRef, String> {
        // The current wallpaper may still be recording. Keep stop controls
        // live across snapshot sync, before any renderer trial or mutation.
        let install =
            self.save_while_watching(gate, id, emit, true, None, false, move |dir, _| {
                store::snapshots::install_bundle(dir, &source)
                    .map_err(|e| io::Error::other(e).into())
            })?;
        if let Some(reason) = install.revoked {
            self.waiting = None;
            return Err(format!("{reason} Bundle Apply cancelled."));
        }
        install
            .result
            .map_err(|_| "Bundle snapshot writer stopped unexpectedly.")?
            .map_err(|e| format!("Cannot install bundle snapshot: {e}"))
    }

    fn prepare_apply(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        action: Action,
        emit: &mut dyn FnMut(Report),
    ) -> Result<Candidate, String> {
        if self.recovery {
            return Err("Profile needs recovery. Inspect the file, then Retry.".into());
        }
        let action = match action {
            Action::ApplyScene(wallpaper) => {
                wallpaper.validate()?;
                let mut candidate = match wallpaper {
                    WallpaperProfile::LegacyNamed(profile)
                        if self.saved.as_ref().is_some_and(SavedProfile::is_v3) =>
                    {
                        // Keep a v3 launcher at v3. A legacy literal output
                        // becomes one assignment, with identical launch inputs.
                        let DisplayTarget::Named(output) = profile.selected_output else {
                            unreachable!("validated named profile")
                        };
                        self.independent_candidate(
                            WallpaperProfile::Independent {
                                assignments: BTreeMap::from([(
                                    output,
                                    store::Assignment {
                                        render: profile.render,
                                        engine: profile.engine,
                                    },
                                )]),
                                overrides: profile.overrides,
                            },
                            false,
                            Some(id),
                        )?
                    }
                    WallpaperProfile::Shared(profile) | WallpaperProfile::LegacyNamed(profile) => {
                        self.apply_candidate(profile, false, id)?
                    }
                    wallpaper @ WallpaperProfile::Independent { .. } => {
                        self.independent_candidate(wallpaper, false, Some(id))?
                    }
                };
                candidate.scene = true;
                self.waiting = None;
                return Ok(candidate);
            }
            action => action,
        };
        let (action, per_monitor) = match action {
            Action::PerMonitor(action) => (*action, true),
            action => (action, false),
        };
        let profile = match action {
            Action::ApplyPipes(profile)
            | Action::ApplyDrop(profile)
            | Action::ApplyPaperX(profile) => {
                // The decoded engine determines the adapter; validation is also
                // done before stopping the current child on Restore and Retry.
                profile.validate()?;
                profile
            }
            Action::Apply(
                shader,
                output,
                render,
                audio,
                recipe,
                mut audio_controls,
                beat_clock,
                overrides,
                audio_app,
                brightness,
            ) => {
                if matches!(&output, DisplayTarget::Named(name) if !wire::valid_output(name)) {
                    return Err("Expected one literal output name.".into());
                }
                store::validate_audio_app(audio, audio_app.as_deref())?;
                audio_controls.validate_with_beat_clock(audio, recipe, beat_clock)?;
                store::validate_brightness(brightness)?;
                render.validate()?;
                store::validate_overrides(&overrides)?;
                let expected = match &shader {
                    ShaderSource::Imported(_, digest) => Some(*digest),
                    _ => None,
                };
                let content = match shader {
                    ShaderSource::Library(ref path)
                    | ShaderSource::Imported(ref path, _)
                    | ShaderSource::Favorite(ref path) => {
                        let read = if expected.is_some()
                            || crate::bundle::path(path)
                            || matches!(shader, ShaderSource::Favorite(_))
                        {
                            wire::read_library_source
                        } else {
                            wire::read_source
                        };
                        let source = read(path).map_err(|e| {
                            format!(
                                "Cannot read {}: {e}. Check the file and apply again.",
                                path.display()
                            )
                        })?;
                        if expected.is_some_and(|digest| blake3::hash(&source) != digest) {
                            return Err("Imported shader changed before Apply. Review the local file and try again.".into());
                        }
                        let origin = path.to_str().ok_or("Shader path must be UTF-8")?.to_owned();
                        if crate::bundle::path(path) {
                            let snapshot = self.install_bundle(gate, id, emit, source)?;
                            store::PaperToyContent::Bundle { origin, snapshot }
                        } else {
                            store::PaperToyContent::Glsl {
                                shader_path: origin,
                                shader_source: String::from_utf8(source)
                                    .map_err(|e| e.to_string())?,
                            }
                        }
                    }
                    ShaderSource::CommunityFavorite(path, shader_source) => {
                        store::PaperToyContent::Glsl {
                            shader_path: path.to_str().ok_or("Shader path must be UTF-8")?.into(),
                            shader_source: shader_source.into(),
                        }
                    }
                    ShaderSource::CommunityBundle(path, bytes) => {
                        let origin = path.to_str().ok_or("Shader path must be UTF-8")?.into();
                        let snapshot = self.install_bundle(gate, id, emit, bytes.to_vec())?;
                        store::PaperToyContent::Bundle { origin, snapshot }
                    }
                    ShaderSource::Confirmed
                    | ShaderSource::ConfirmedOn(_)
                    | ShaderSource::SharedSnapshot(_) => {
                        let witness = self.read_witness(gate.directory())?;
                        let saved = self.read_checked_profile(witness)?;
                        let Some(saved) = saved.filter(|p| Some(p) == self.saved.as_ref()) else {
                            if witness.is_some() || per_monitor {
                                return Err(self.needs_inspection(
                                    "The saved wallpaper changed before applying settings",
                                ));
                            }
                            self.recovery = true;
                            self.retry = true;
                            return Err("The saved wallpaper changed. Retry to reload it before applying settings.".into());
                        };
                        if let ShaderSource::SharedSnapshot(reference) = shader {
                            reference
                                .resolve(&saved.profile)
                                .ok_or(SharedShader::MISSING)?
                                .clone()
                        } else {
                            let confirmed_output = match shader {
                                ShaderSource::ConfirmedOn(name) => DisplayTarget::Named(name),
                                _ => output.clone(),
                            };
                            let spec = match (&saved.profile, &confirmed_output) {
                                (
                                    WallpaperProfile::Independent { assignments, .. },
                                    DisplayTarget::Named(name),
                                ) => assignments.get(name).map(|a| a.launch(name)),
                                _ => saved.profile.single().cloned(),
                            }
                            .ok_or("No confirmed shader for this display.")?;
                            wire::shader(&spec)?.content.clone()
                        }
                    }
                };
                // Bundle channels come from the manifest, not the GLSL preference.
                if matches!(content, store::PaperToyContent::Bundle { .. })
                    || audio == AudioMode::Off
                {
                    audio_controls.bind_audio_channel0 = false;
                }
                ConfirmedProfile {
                    selected_output: output,
                    render,
                    overrides,
                    engine: store::Engine::PaperToy {
                        content,
                        brightness,
                        audio: store::AudioSettings {
                            mode: audio,
                            audio_app,
                            recipe,
                            controls: audio_controls,
                            beat_clock,
                        },
                    },
                }
            }
            _ => unreachable!("only wallpaper Apply is prepared here"),
        };
        self.waiting = None;
        self.apply_candidate(profile, per_monitor, id)
    }
    fn lost(&mut self, why: impl std::fmt::Display) -> String {
        self.microphone_prompt = None;
        self.take_renderer();
        self.retry = true;
        format!("Renderer stopped: {why}.")
    }
    fn waiting_message(output: &DisplayTarget) -> String {
        match output {
            DisplayTarget::Named(name) => {
                format!("Waiting for display: {name}. Reconnect it, then Retry.")
            }
            DisplayTarget::All => "Waiting for display. Connect a display, then Retry.".into(),
        }
    }
    fn output_lost(&mut self) -> String {
        self.microphone_prompt = None;
        let r = self.take_renderer().expect("owned renderer reported loss");
        // Never replay an interrupted trial. Retry reads whichever revision
        // actually made it to disk, even if loss interrupted FINALIZE.
        self.waiting = None;
        self.retry = true;
        Self::waiting_message(r.output())
    }
    fn control(&mut self, op: u8, id: u64, bytes: &[u8]) -> Result<u8, String> {
        self.check_quiet_transaction()?;
        let status = self
            .active
            .shared_mut()
            .and_then(OwnedRenderer::papertoy_mut)
            .ok_or("PaperToy transaction has no PaperToy renderer")?
            .request(op, id, bytes, &mut self.quiet.guard(&self.dir));
        self.check_quiet_transaction()?;
        let status = status.map_err(|e| self.lost(e))?;
        if status == wire::OUTPUT_LOST {
            return Err(self.output_lost());
        }
        Ok(status)
    }
    fn decide(&mut self, op: u8, id: u64, want: u8) -> Result<(), String> {
        if self.control(op, id, &[])? != want {
            return Err(self.lost("unexpected transaction decision reply"));
        }
        Ok(())
    }
    fn submit(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        submission: Submission,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        self.submit_with_quiet_exit(gate, id, submission, emit, &mut None)
    }

    fn submit_with_quiet_exit(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        submission: Submission,
        emit: &mut dyn FnMut(Report),
        quiet_exit: &mut Option<u64>,
    ) -> Result<String, String> {
        let candidate = match &submission {
            Submission::Request(c) | Submission::Retry(c) | Submission::Confirmed(c) => c,
        };
        let port = self.performance_port.load(Ordering::Acquire);
        let conflict = candidate.independent.as_ref().map_or_else(
            || port != 0 && candidate.profile.engine.beat_clock_port() == Some(port),
            |change| crate::performance::port_conflicts(port, change.wallpaper()),
        );
        if conflict {
            return Err(crate::performance::PORT_CONFLICT.into());
        }
        if candidate.independent.is_some() {
            return self.submit_independent(gate, id, submission, emit, quiet_exit);
        }
        // A gain change used to be shader-only: even an invalid shader left the
        // confirmed wallpaper running. Keep that guarantee across replacement
        // by relaunching the saved snapshot, never the failed draft or origin.
        let epoch = self.quiet.epoch;
        let was_running = self.active.is_running();
        let was_native = matches!(
            self.active.shared(),
            Some(OwnedRenderer::Drop(_) | OwnedRenderer::Pipes(_) | OwnedRenderer::PaperX(_))
        );
        let mut may_restore = false;
        let mut native_stop = None;
        let result = self.submit_once(
            gate,
            id,
            submission,
            emit,
            &mut may_restore,
            &mut native_stop,
            quiet_exit,
        );
        // Close after the last provisional operation, including live rollback.
        if let Some(quiet) = native_stop.and_then(|stop| stop.take(true)) {
            if quiet_exit.is_some() {
                // Quiet never exited. Do not publish over a peer's newer policy.
                return Err("Wallpaper Apply cancelled before exiting Quiet mode.".into());
            }
            let was_running = self.stop_renderers();
            self.paused |= was_running || (may_restore && self.saved.is_some());
            self.waiting = None;
            self.retry = false;
            self.defer_restore = true;
            return Err(if quiet {
                self.set_quiet(true).unwrap_or_else(|e| e)
            } else {
                "Wallpaper change cancelled. Wallpaper stopped.".into()
            });
        }
        match result {
            Err(why)
                if may_restore
                    && self.quiet.epoch == epoch
                    && !self.active.is_running()
                    && !self.recovery
                    && !self.stop.load(Ordering::Acquire) =>
            {
                let result = self.restore_previous(gate, id, emit).unwrap_or_else(|e| e);
                Err(format!("Wallpaper change failed. {why} {result}"))
            }
            Ok(waiting)
                if may_restore
                    && self.quiet.epoch == epoch
                    && !self.active.is_running()
                    && !self.stop.load(Ordering::Acquire)
                    && self.waiting.as_ref().is_some_and(|c| {
                        was_native
                            || matches!(
                                c.profile.engine,
                                store::Engine::Drop { .. }
                                    | store::Engine::Pipes { .. }
                                    | store::Engine::PaperX { .. }
                            )
                    }) =>
            {
                let candidate = self.waiting.take();
                let result = self.restore_previous(gate, id, emit).unwrap_or_else(|e| e);
                if !self.recovery && !self.defer_restore && !self.stop.load(Ordering::Acquire) {
                    // Retry the pending display request, but never reuse mic consent.
                    self.waiting = candidate;
                    self.retry = true;
                }
                Ok(format!("{waiting} {result}"))
            }
            Err(why) if was_running && self.quiet.epoch != epoch && self.saved.is_some() => {
                self.paused = true;
                Err(why)
            }
            result => result,
        }
    }
    fn check_quiet_transaction(&mut self) -> Result<(), String> {
        if let Some(change) = self.refresh_quiet() {
            return Err(change);
        }
        if self.quiet().blocks_playback() {
            return Err(self.quiet().status().into());
        }
        Ok(())
    }
    fn check_apply_policy(&mut self, quiet_exit: Option<u64>) -> Result<(), String> {
        let Some(epoch) = quiet_exit else {
            return self.check_quiet_transaction();
        };
        self.refresh_quiet();
        if self.quiet.epoch != epoch {
            return Err(format!(
                "Quiet mode changed. {} Try again.",
                self.quiet().status()
            ));
        }
        if self.quiet() != Quiet::On {
            return Err(self.quiet().status().into());
        }
        Ok(())
    }

    fn begin_prepared_apply(&mut self, quiet_exit: &mut Option<u64>) -> Result<(), String> {
        if quiet_exit.is_some() {
            if self.stop.load(Ordering::Acquire) {
                return Err("Quitting; wallpaper not started.".into());
            }
            // Check against the original On epoch, then CAS that pinned record.
            // The ordinary playback checks now observe the Off record we wrote.
            self.check_apply_policy(*quiet_exit)?;
            self.set_quiet(false)?;
            *quiet_exit = None;
            self.check_quiet_transaction()?;
            self.defer_restore = false;
        }
        Ok(())
    }

    fn check_drop_presets(
        &mut self,
        settings: &store::DropSettings,
        id: u64,
        emit: &mut dyn FnMut(Report),
        stop: &SaveStop,
        quiet_exit: Option<u64>,
    ) -> Result<(), String> {
        // A kernel metadata lookup may never return. Do not join it on
        // cancellation, or start more such workers while one is stuck.
        if let Some(previous) = self.preset_preflight.take() {
            if !previous.is_finished() {
                self.preset_preflight = Some(previous);
                return Err("An earlier MilkDrop preset check is still blocked. Try again when its storage is available.".into());
            }
            let _ = previous.join();
        }
        let mut progress =
            self.status_report(id, "Checking MilkDrop preset locations…".into(), false);
        progress.save_progress = true;
        progress.save_stop = Some(stop.clone());
        emit(progress);

        let deadline = Instant::now() + PRESET_PREFLIGHT_TIMEOUT;
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let settings = settings.clone();
        #[cfg(test)]
        let mut before_metadata = self.before_preset_metadata.take();
        let worker = std::thread::Builder::new()
            .name("runepaper-preset-check".into())
            .spawn(move || {
                crate::drop::preflight(&settings, &worker_cancelled, |path| {
                    #[cfg(test)]
                    if let Some(before) = before_metadata.take() {
                        before(path);
                    }
                    fs::metadata(path)
                })
            });
        let result = loop {
            let finished = worker.as_ref().is_ok_and(|w| w.is_finished());
            let remaining = deadline.saturating_duration_since(Instant::now());
            let closing = finished || worker.is_err() || remaining.is_zero();
            if self.stop.load(Ordering::Acquire) {
                self.stop_renderers();
                break Err("Quitting; playback stopped.".into());
            }
            if stop.requested() {
                break Err("MilkDrop preset check cancelled.".into());
            }
            if let Err(text) = self.check_apply_policy(quiet_exit) {
                break Err(text);
            }
            if closing {
                break if !remaining.is_zero() || worker.is_err() {
                    Ok(())
                } else {
                    Err("MilkDrop preset check timed out. Check that the preset storage is available.".into())
                };
            }
            std::thread::sleep(remaining.min(SAVE_POLL));
        };
        if let Err(error) = result {
            cancelled.store(true, Ordering::Release);
            self.preset_preflight = worker.ok();
            return Err(error);
        }
        worker
            .map_err(|e| format!("Cannot start MilkDrop preset check: {e}"))?
            .join()
            .map_err(|_| "MilkDrop preset check stopped unexpectedly".to_string())?
            .map_err(|e| e.to_string())
    }

    fn save_while_watching<T: Send + 'static>(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        emit: &mut dyn FnMut(Report),
        installing_bundle: bool,
        transaction_stop: Option<&SaveStop>,
        live_rollback: bool,
        write: impl FnOnce(&Path, &PlaybackGate) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<SaveSettlement<T>, String> {
        // Advertise the stop slot before the writer can enter a blocking call.
        // This is a progress update, not a confirmation of the saved profile.
        let stop_capture = transaction_stop.cloned().or_else(|| {
            ((installing_bundle && self.active.is_running())
                || self
                    .current_audio_owner()
                    .and_then(OwnedRenderer::audio)
                    .is_some_and(AudioMode::uses_microphone))
            .then(SaveStop::default)
        });
        if let Some(stop) = &stop_capture {
            let mut progress = self.report(
                id,
                if installing_bundle {
                    "Saving bundle snapshot…".into()
                } else if self
                    .current_audio_owner()
                    .and_then(OwnedRenderer::audio)
                    .is_some_and(AudioMode::uses_microphone)
                {
                    "Microphone capture requested. Saving wallpaper…".into()
                } else {
                    "Saving wallpaper…".into()
                },
                false,
            );
            progress.save_progress = true;
            progress.save_stop = Some(stop.clone());
            emit(progress);
        }
        let dir = self.dir.clone();
        let gate = Arc::clone(gate);
        let writer = std::thread::Builder::new()
            .name("runepaper-profile-save".into())
            .spawn(move || {
                // If the controller quits, this reference still fences peers
                // until the store call settles and releases its directory lock.
                let result = write(&dir, &gate);
                drop(gate);
                result
            });
        // Keep the inbox serialized until this save settles. Only this thread
        // owns the renderer; the writer cannot start, finalize or restore it.
        let mut revoked = None;
        let mut observe = |closing: bool| -> Result<(), String> {
            if self.stop.load(Ordering::Acquire) {
                self.stop_renderers();
                // A blocked fsync cannot be cancelled by a thread. On shutdown
                // only, leave it to settle or die with the process. No more jobs
                // run here; the writer still holds the playback gate.
                return Err("Quitting; playback stopped.".into());
            }
            if let Some(quiet) = stop_capture.as_ref().and_then(|stop| stop.take(closing)) {
                // Stop and reap before touching the filesystem, even if
                // publishing Quiet itself will fail or block.
                let microphone = self
                    .current_audio_owner()
                    .and_then(OwnedRenderer::audio)
                    .is_some_and(AudioMode::uses_microphone);
                self.stop_renderers();
                self.paused = true;
                self.defer_restore = true;
                let text = if microphone {
                    "Paused. Microphone capture stopped."
                } else {
                    "Paused."
                };
                revoked = Some(text.to_string());
                let mut progress =
                    self.report(id, format!("{text} Waiting for the save to finish."), false);
                progress.save_progress = true;
                emit(progress);
                if quiet {
                    let text = self.set_quiet(true).unwrap_or_else(|e| e);
                    revoked = Some(text.clone());
                    emit(self.report(id, text, true));
                }
            }
            let quiet = self.refresh_quiet();
            let named_loss = if quiet.is_none() && revoked.is_none() {
                self.poll_independent_loss()
            } else {
                None
            };
            let loss = if quiet.is_none() && revoked.is_none() {
                self.active
                    .shared_mut()
                    .map(|r| r.poll_output_lost(&mut self.quiet.guard(&self.dir)))
            } else {
                None
            };
            if let Some(text) = quiet.or_else(|| self.reconcile_quiet()) {
                revoked.get_or_insert_with(|| text.clone());
                emit(self.report(id, text, true));
            } else if revoked.is_none() {
                if let Some(text) = named_loss {
                    let mut progress = self.status_report(id, text, false);
                    progress.save_progress = true;
                    progress.save_stop = stop_capture.clone();
                    emit(progress);
                }
                revoked = match loss {
                    Some(Ok(true)) => Some(self.output_lost()),
                    Some(Err(e)) => Some(self.lost(e)),
                    _ => None,
                };
                if stop_capture.is_some()
                    && let Some(text) = &revoked
                {
                    let mut progress = self.report(id, text.clone(), false);
                    progress.save_progress = true;
                    emit(progress);
                }
            }
            Ok(())
        };
        let result = match writer {
            Ok(writer) => {
                while !writer.is_finished() {
                    observe(false)?;
                    std::thread::sleep(SAVE_POLL);
                }
                writer.join()
            }
            Err(e) => Ok(Err(e.into())),
        };
        // Check policy and renderer again after observing settlement,
        // including for a replacement that has no FINALIZE exchange.
        let needs_rollback = live_rollback
            && matches!(&result, Ok(Err(e)) if !matches!(e, StoreError::DurabilityUncertain(_)));
        observe(!needs_rollback)?;
        Ok(SaveSettlement { result, revoked })
    }

    fn adopt_published(&mut self, saved: SavedProfile) {
        self.adopt_saved(Some(saved));
    }

    fn adopt_saved(&mut self, saved: Option<SavedProfile>) {
        if self.saved != saved {
            if let (
                Some(WallpaperProfile::Independent {
                    assignments: old, ..
                }),
                Some(WallpaperProfile::Independent {
                    assignments: new, ..
                }),
            ) = (
                self.saved.as_ref().map(|s| &s.profile),
                saved.as_ref().map(|s| &s.profile),
            ) {
                self.authorized_connectors.retain(|key| {
                    old.get(key)
                        .is_some_and(|assignment| new.get(key) == Some(assignment))
                });
            } else {
                self.authorized_connectors.clear();
            }
            self.pending_reconnect
                .retain(|key| self.authorized_connectors.contains(key));
            self.disconnected
                .retain(|key| self.authorized_connectors.contains(key));
            self.renderer_matches_saved = false;
        }
        self.saved = saved;
    }

    fn reconcile_stopped_save(&mut self, c: &Candidate, settlement: SaveSettlement<i64>) -> String {
        self.take_renderer();
        self.waiting = None;
        let next_revision = c.expected.as_ref().map_or(0, |s| s.revision).checked_add(1);
        let (status, allow_prior, candidate_revision) = match settlement.result {
            Ok(Ok(revision)) => ("Saved; playback unconfirmed.".into(), false, Some(revision)),
            Ok(Err(StoreError::DurabilityUncertain(e))) => (
                format!("Save durability uncertain: {e}."),
                true,
                next_revision,
            ),
            Ok(Err(e)) => (format!("Could not save: {e}."), true, None),
            Err(_) => (
                "Profile writer stopped unexpectedly; save outcome uncertain.".into(),
                true,
                next_revision,
            ),
        };
        let visible = match self.read_profile() {
            Ok(actual) if allow_prior && actual == c.expected => {
                self.adopt_saved(actual);
                Some("Previous profile is unchanged.")
            }
            Ok(Some(actual))
                if Some(actual.revision) == candidate_revision
                    && actual
                        == SavedProfile::for_save(
                            actual.revision,
                            c.profile.clone().into(),
                            c.expected.as_ref(),
                        ) =>
            {
                if let Some(profile) = actual
                    .profile
                    .single()
                    .filter(|p| matches!(p.engine, store::Engine::Drop { .. }))
                    && self.drop_renderer.is_some()
                {
                    self.restored_drop = Some(profile.clone());
                }
                self.adopt_published(actual);
                Some("Candidate is visible in the saved profile.")
            }
            _ => None,
        };
        self.recovery = visible.is_none();
        if self.recovery {
            // Retry can inspect a third or unreadable record, not play it.
            self.defer_restore = true;
        }
        self.retry = !self.quiet().blocks_playback() && (!self.defer_restore || self.recovery);
        let detail = visible.unwrap_or("Saved profile could not be reconciled. Inspect it, then Retry to reload without starting playback.");
        let reason = settlement
            .revoked
            .map_or_else(String::new, |why| format!(" {why}"));
        format!("{status}{reason} {detail}")
    }
    fn apply_plan(&self, c: &Candidate, shader: &wire::Shader<'_>) -> ApplyPlan {
        Self::plan(self.active.shared(), &c.profile, shader, c.restore)
    }
    fn plan(
        renderer: Option<&OwnedRenderer>,
        profile: &ConfirmedProfile,
        shader: &wire::Shader<'_>,
        restore: bool,
    ) -> ApplyPlan {
        let Some(r) = renderer.and_then(OwnedRenderer::papertoy) else {
            return ApplyPlan::StartOrReplace;
        };
        if restore
            || r.version != shader.version()
            || r.output != profile.selected_output
            || r.render != profile.render
            || (profile.selected_output == DisplayTarget::All && r.overrides != profile.overrides)
            || r.audio != shader.audio
            || r.audio_app.as_deref() != shader.audio_app
            || r.beat_clock != shader.beat_clock
            || r.audio_controls.bind_audio_channel0 != shader.audio_controls.bind_audio_channel0
        {
            return ApplyPlan::StartOrReplace;
        }
        let params = r.brightness != shader.brightness
            || r.recipe != shader.recipe
            || r.audio_controls != shader.audio_controls;
        // The pinned renderer accepts clock-only effects at startup, but
        // managed parameter trials still require capture for reactive values.
        if params
            && (!r.supports_params
                || (r.audio == AudioMode::Off
                    && (shader.recipe != store::AudioRecipe::ShaderOnly
                        || shader.audio_controls.time_reactive
                        || shader.audio_controls.visual_reactive)))
        {
            return ApplyPlan::StartOrReplace;
        }
        match (r.content_id != shader.content_id(), params) {
            (true, true) => ApplyPlan::ShaderAndParamsTrial,
            (true, false) => ApplyPlan::ShaderTrial,
            (false, true) => ApplyPlan::ParamsTrial,
            (false, false) => ApplyPlan::Unchanged,
        }
    }
    fn validate_paperx_pool(
        &self,
        engine: &store::Engine,
        catalog: &mut Option<Vec<crate::paperx::Hack>>,
    ) -> Result<(), String> {
        let store::Engine::PaperX { settings } = engine else {
            return Ok(());
        };
        // Fixed mode does not use the catalog or pass any rotation filters.
        if settings.rotation.is_fixed() {
            return Ok(());
        }
        if catalog.is_none() {
            let bin = self
                .paperx_renderer
                .as_deref()
                .ok_or(crate::paperx::MISSING)?;
            *catalog = Some(crate::paperx::catalog(bin, &self.stop)?);
        }
        crate::paperx::validate_rotation_pool(settings, catalog.as_deref().unwrap())
    }

    fn submit_once(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        submission: Submission,
        emit: &mut dyn FnMut(Report),
        may_restore: &mut bool,
        native_stop: &mut Option<SaveStop>,
        quiet_exit: &mut Option<u64>,
    ) -> Result<String, String> {
        self.check_apply_policy(*quiet_exit)?;
        let (c, confirmed, explicit_request) = match submission {
            Submission::Request(c) => (c, false, true),
            Submission::Retry(c) => (c, false, false),
            Submission::Confirmed(c) => (c, true, false),
        };
        let paper = match &c.profile.engine {
            store::Engine::PaperToy { .. } => Some(wire::shader(&c.profile)?),
            store::Engine::Pipes { .. }
            | store::Engine::Drop { .. }
            | store::Engine::PaperX { .. } => None,
        };
        let paperx = matches!(c.profile.engine, store::Engine::PaperX { .. });
        let drop_settings = crate::drop::settings(&c.profile.engine).ok();
        if drop_settings.is_some() && self.drop_renderer.is_none() {
            return Err(crate::drop::MISSING.into());
        }
        let plan = paper.as_ref().map_or(ApplyPlan::StartOrReplace, |shader| {
            self.apply_plan(&c, shader)
        });
        let same_native_stream = !c.restore
            && quiet_exit.is_none()
            && matches!(&self.active, ActiveSet::Shared(Some(slot)) if slot.can_update_native(&c.profile));
        // Only an explicit Apply keeping this exact capture stream can reuse consent.
        let needs_microphone_confirmation = c.profile.engine.audio_mode().uses_microphone()
            && !confirmed
            && (c.scene
                || !(explicit_request
                    && (same_native_stream || plan != ApplyPlan::StartOrReplace)));
        if needs_microphone_confirmation && quiet_exit.is_none() {
            self.microphone_prompt = Some((id, c));
            return Err("Open Settings to confirm microphone capture for this wallpaper.".into());
        }
        // Draft-only inspection does not hold this gate. Always inspect the
        // current witness under it again before giving a renderer any input.
        let previous_intent = self.read_witness(gate.directory())?;
        if (previous_intent.is_some() || quiet_exit.is_some())
            && self.read_checked_profile(previous_intent)? != c.expected
        {
            return Err(
                self.needs_inspection("The saved wallpaper changed before starting playback")
            );
        }
        let intent = if c.restore {
            None
        } else {
            store::preflight(c.expected.as_ref(), &c.profile.clone().into())
                .map_err(|e| e.to_string())?;
            Some(Intent::new(c.expected.as_ref(), &c.profile).map_err(|e| e.to_string())?)
        };
        let trial = !matches!(plan, ApplyPlan::StartOrReplace | ApplyPlan::Unchanged);
        let bytes = paper
            .as_ref()
            .map(|shader| shader.payload(&self.dir))
            .transpose()
            .inspect_err(|_| self.retry = quiet_exit.is_none())?;
        let prepared_start = if quiet_exit.is_some() && plan == ApplyPlan::StartOrReplace {
            bytes
                .as_deref()
                .map(|bytes| Renderer::prepare_start(&self.runtime, &c.profile, bytes))
                .transpose()
                .map_err(|e| format!("Cannot stage wallpaper for startup: {e}"))?
        } else {
            None
        };
        let native = if paper.is_some() {
            None
        } else if paperx {
            crate::paperx::args(&c.profile).map_err(|e| e.to_string())?;
            self.validate_paperx_pool(&c.profile.engine, &mut None)?;
            Some((
                self.paperx_renderer.clone().ok_or(crate::paperx::MISSING)?,
                crate::paperx::TITLE,
            ))
        } else if let Some(settings) = drop_settings {
            // Validate arguments even for a pending microphone prompt. Actual
            // renderer startup still takes the separate consent flag below.
            let bin = self.drop_renderer.clone().ok_or(crate::drop::MISSING)?;
            crate::drop::args_at(&bin, &c.profile, true).map_err(|e| e.to_string())?;
            if crate::drop::has_external_presets(settings) {
                let stop = native_stop.insert(SaveStop::default());
                self.check_drop_presets(settings, id, emit, stop, *quiet_exit)?;
            }
            Some((bin, "MilkDrop"))
        } else {
            crate::pipes::args(&c.profile).map_err(|e| e.to_string())?;
            Some((
                self.pipes_renderer.clone().ok_or(crate::pipes::MISSING)?,
                "3D Pipes",
            ))
        };
        if quiet_exit.is_some() {
            let stopped = if needs_microphone_confirmation {
                native_stop
                    .take()
                    .and_then(|stop| stop.take(true))
                    .is_some()
            } else {
                native_stop.as_ref().is_some_and(SaveStop::requested)
            };
            if stopped {
                return Err("MilkDrop Apply cancelled before exiting Quiet mode.".into());
            }
        }
        self.begin_prepared_apply(quiet_exit)?;
        if needs_microphone_confirmation {
            self.microphone_prompt = Some((id, c));
            return Err("Open Settings to confirm microphone capture for this wallpaper.".into());
        }
        let mut native_live = false;
        let (title, brightness) = if let Some(shader) = paper {
            let title = name(Path::new(shader.shader_path));
            let bytes = bytes.expect("prepared PaperToy payload");
            if trial {
                let params = wire::encode_render_params(
                    shader.brightness,
                    shader.recipe,
                    shader.audio_controls,
                );
                let (status, expected) = match plan {
                    ApplyPlan::ShaderTrial => (self.control(1, id, &bytes)?, wire::SWAPPED),
                    ApplyPlan::ParamsTrial => (
                        self.control(wire::OP_SET_PARAMS, id, &params)?,
                        wire::PARAMS_PREPARED,
                    ),
                    ApplyPlan::ShaderAndParamsTrial => {
                        let payload = [params.as_slice(), bytes.as_ref()].concat();
                        (
                            self.control(wire::OP_APPLY_WITH_PARAMS, id, &payload)?,
                            wire::SWAPPED,
                        )
                    }
                    _ => unreachable!(),
                };
                match status {
                    op if op == expected => (),
                    wire::INVALID_PARAMS => return Err("PaperToy rejected the render parameters. Check brightness and audio settings.".into()),
                    wire::PARAM_RESOURCE_LIMIT => return Err("Not enough rendering resources for these settings. Reduce render scale or disable the playback effect.".into()),
                    wire::RESOURCE_LIMIT => return Err(wire::LIMIT_HINT.into()),
                    op @ (0x90 | 0x91 | 0x94) => {
                        let kind = match op {
                            0x90 => "compile",
                            0x91 => "link",
                            _ => "source",
                        };
                        return Err(format!(
                            "Shader {kind} error in {title}. Fix the shader and apply again. {}",
                            self.active.shared().and_then(OwnedRenderer::papertoy).unwrap().detail()
                        ));
                    }
                    _ => return Err(self.lost("unexpected APPLY reply")),
                }
            } else if plan == ApplyPlan::StartOrReplace {
                self.check_quiet_transaction()?;
                // Never overlap surfaces or restart after a rejected live trial.
                *may_restore = self.take_renderer().is_some_and(|r| {
                    r.papertoy().is_none_or(|r| {
                        r.brightness != shader.brightness
                            || r.version != shader.version()
                            || r.beat_clock != shader.beat_clock
                            || (r.beat_clock.enabled && r.audio == AudioMode::Off)
                    })
                });
                *may_restore |= self.stop_renderers();
                let started = {
                    let mut guard = self.quiet.guard(&self.dir);
                    match prepared_start {
                        Some(prepared) => Renderer::start_prepared(
                            &self.bin,
                            self.wallpaper_feed.as_ref(),
                            &c.profile,
                            prepared,
                            self.stop.clone(),
                            &mut guard,
                        ),
                        None => Renderer::start(
                            &self.bin,
                            self.wallpaper_feed.as_ref(),
                            &self.runtime,
                            &c.profile,
                            &bytes,
                            self.stop.clone(),
                            &mut guard,
                        ),
                    }
                };
                self.check_quiet_transaction()?;
                let (r, op) = started.map_err(|e| self.lost(e))?;
                if matches!(op, wire::WAITING | wire::OUTPUT_LOST) {
                    let msg = Self::waiting_message(&c.profile.selected_output);
                    self.waiting = (op == wire::WAITING).then_some(c);
                    self.retry = true;
                    return Ok(msg);
                }
                if op == wire::RESOURCE_LIMIT {
                    return Err(self.lost(wire::LIMIT_HINT));
                }
                if !wire::is_ready(op) {
                    return Err(self.lost("unexpected startup reply"));
                }
                self.set_shared_renderer(OwnedRenderer::PaperToy(r), c.profile.clone(), id);
            }
            (title, Some(shader.brightness))
        } else {
            let (bin, title) = native.expect("prepared native renderer");
            self.check_quiet_transaction()?;
            if same_native_stream {
                if self.read_checked_profile(previous_intent)? != c.expected {
                    return Err(self.needs_inspection("Saved wallpaper changed before live update"));
                }
                let stop = native_stop.get_or_insert_with(SaveStop::default);
                let mut progress = self.status_report(id, format!("Updating {title}…"), false);
                progress.save_progress = true;
                progress.save_stop = Some(stop.clone());
                emit(progress);
                if let ActiveSet::Shared(Some(slot)) = &mut self.active {
                    let mut guard = self.quiet.guard(&self.dir);
                    let update =
                        Slot::update_native(&mut slot.renderer, &slot.applied, &c.profile, || {
                            guard()?;
                            if stop.requested() || self.stop.load(Ordering::Acquire) {
                                return Err(io::ErrorKind::Interrupted.into());
                            }
                            Ok(())
                        });
                    if let Err(error) = &update
                        && paperx
                        && crate::paperx::kept_previous(error)
                    {
                        return Err(format!("{error}. The previous wallpaper is unchanged."));
                    }
                    native_live = update.is_ok();
                }
                if !native_live {
                    // A partial update is not a confirmed snapshot. Never
                    // leave that child playing if fallback is no longer legal.
                    *may_restore = self.stop_renderers();
                    self.check_quiet_transaction()?;
                    if self.read_checked_profile(previous_intent)? != c.expected {
                        return Err(
                            self.needs_inspection("Saved wallpaper changed before live fallback")
                        );
                    }
                }
            }
            let starting_native = native_stop.is_none();
            if starting_native {
                *native_stop = Some(SaveStop::default());
            }
            let shutdown = self.stop.clone();
            let check_stop = || {
                if shutdown.load(Ordering::Acquire)
                    || native_stop.as_ref().is_some_and(SaveStop::requested)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Wallpaper change cancelled",
                    ));
                }
                Ok(())
            };
            check_stop().map_err(|e| e.to_string())?;
            if !native_live {
                if !confirmed && c.profile.engine.audio_mode().uses_microphone() {
                    self.paused = self.saved.is_some();
                    *may_restore = false;
                    self.microphone_prompt = Some((id, c));
                    return Err(format!(
                        "{title} live update failed. Confirm microphone capture to restart it."
                    ));
                }
                // Reap the old child first, including any active microphone stream.
                let stopped_microphone = self
                    .current_audio_owner()
                    .and_then(OwnedRenderer::audio)
                    .is_some_and(AudioMode::uses_microphone);
                *may_restore |= self.stop_renderers();
                if stopped_microphone || starting_native {
                    let text = if stopped_microphone {
                        format!("Microphone stopped. Starting {title}…")
                    } else {
                        format!("Starting {title}…")
                    };
                    let mut progress = self.report(id, text, false);
                    // Keep Apply interruptible while waiting for READY or legacy rejection.
                    progress.save_progress = true;
                    progress.save_stop = native_stop.clone();
                    emit(progress);
                }
                let started = if paperx {
                    let mut quiet_guard = self.quiet.guard(&self.dir);
                    crate::paperx::PaperXRenderer::start(
                        &bin,
                        &c.profile,
                        &self.stop,
                        || {
                            quiet_guard()?;
                            check_stop()
                        },
                        confirmed,
                    )
                    .map(|r| r.map(OwnedRenderer::PaperX))
                } else if drop_settings.is_some() {
                    let mut quiet_guard = self.quiet.guard(&self.dir);
                    crate::drop::DropRenderer::start(
                        &bin,
                        &c.profile,
                        &self.stop,
                        || {
                            quiet_guard()?;
                            check_stop()
                        },
                        confirmed,
                    )
                    .map(|r| r.map(OwnedRenderer::Drop))
                } else {
                    let mut quiet_guard = self.quiet.guard(&self.dir);
                    crate::pipes::PipesRenderer::start(
                        &bin,
                        &c.profile,
                        &self.stop,
                        || {
                            quiet_guard()?;
                            check_stop()
                        },
                        confirmed,
                    )
                    .map(|r| r.map(OwnedRenderer::Pipes))
                };
                check_stop().map_err(|e| e.to_string())?;
                self.check_quiet_transaction()?;
                match started.map_err(|e| self.lost(format!("Cannot start {title}: {e}")))? {
                    Some(r) => self.set_shared_renderer(r, c.profile.clone(), id),
                    None => {
                        let msg = Self::waiting_message(&c.profile.selected_output);
                        self.waiting = Some(c);
                        self.retry = true;
                        return Ok(msg);
                    }
                }
            }
            (title, None)
        };
        // A rejected or not-yet-ready replacement hasn't ended a pause.
        self.paused = false;
        self.check_quiet_transaction()?;
        self.retry = false;
        let gain = brightness
            .filter(|&value| value != store::FULL_BRIGHTNESS)
            .map_or_else(String::new, |value| format!(" Brightness: {value}%."));
        if c.restore {
            self.renderer_matches_saved = true;
            if c.initialize_draft {
                self.restored_brightness = brightness;
            }
            return Ok(format!(
                "Restored {title} on {} from the saved source.{gain}",
                c.profile.selected_output.label()
            ));
        }
        if self.stop.load(Ordering::Acquire) {
            return Err(self.lost("quitting"));
        }
        let intent = intent.expect("save has a recovery witness");
        let candidate = c.clone();
        let settlement = self.save_while_watching(
            gate,
            id,
            emit,
            false,
            native_stop.as_ref(),
            native_live,
            move |dir, gate| save_attempt(dir, gate, &candidate, intent),
        );
        let settlement = match settlement {
            Ok(value) => value,
            Err(error) => {
                if native_live {
                    *may_restore |= self.stop_renderers();
                }
                return Err(error);
            }
        };
        if settlement.revoked.is_some()
            || matches!(
                &settlement.result,
                Err(_) | Ok(Err(StoreError::DurabilityUncertain(_)))
            )
        {
            *may_restore = false;
            return Err(self.reconcile_stopped_save(&c, settlement));
        }
        match settlement.result.expect("writer panic was handled") {
            Ok(revision) => {
                let text = format!(
                    "Confirmed {title} on {} (revision {revision}).{gain}",
                    c.profile.selected_output.label()
                );
                self.adopt_published(SavedProfile::for_save(
                    revision,
                    c.profile.clone().into(),
                    c.expected.as_ref(),
                ));
                if trial {
                    if let Err(why) = self.decide(2, id, wire::FINALIZED) {
                        return Err(format!("Saved; playback unconfirmed. {why}"));
                    }
                    let confirmed = wire::shader(&c.profile)?;
                    let renderer = self
                        .active
                        .shared_mut()
                        .and_then(OwnedRenderer::papertoy_mut)
                        .unwrap();
                    renderer.brightness = confirmed.brightness;
                    renderer.recipe = confirmed.recipe;
                    renderer.audio_controls = confirmed.audio_controls;
                    renderer.content_id = confirmed.content_id();
                }
                if let ActiveSet::Shared(Some(slot)) = &mut self.active {
                    slot.applied = c.profile;
                    slot.generation = id;
                }
                // Only a normal, definitive completion retires an existing
                // recovery witness; inspection and restore never do.
                if let Err(e) = intent.retire(gate.directory()) {
                    eprintln!("Papertoy: Could not retire playback recovery record: {e}");
                }
                self.renderer_matches_saved = true;
                self.confirmed_apply = c.apply_id;
                Ok(text)
            }
            Err(e) => {
                if trial {
                    self.decide(3, id, wire::ROLLED_BACK)?;
                } else if native_live {
                    let restored = if let ActiveSet::Shared(Some(slot)) = &mut self.active {
                        let mut guard = self.quiet.guard(&self.dir);
                        Slot::update_native(&mut slot.renderer, &c.profile, &slot.applied, || {
                            guard()?;
                            if self.stop.load(Ordering::Acquire)
                                || native_stop.as_ref().is_some_and(SaveStop::requested)
                            {
                                return Err(io::ErrorKind::Interrupted.into());
                            }
                            Ok(())
                        })
                        .is_ok()
                    } else {
                        false
                    };
                    if !restored {
                        *may_restore |= self.stop_renderers();
                    }
                } else if plan == ApplyPlan::StartOrReplace {
                    self.take_renderer();
                }
                if previous_intent.is_none()
                    && let Err(e) = intent.retire(gate.directory())
                {
                    eprintln!("Papertoy: Could not retire playback recovery record: {e}");
                }
                let next = if matches!(e, StoreError::Conflict { .. }) {
                    " Retry to reload the saved profile before applying again."
                } else {
                    ""
                };
                // Keep our prior snapshot on conflict. In particular don't let
                // the gain-change fallback launch the competing record.
                self.recovery = matches!(
                    e,
                    StoreError::Conflict { .. }
                        | StoreError::Corrupt(_)
                        | StoreError::UnsupportedVersion(_)
                );
                self.retry = self.recovery || (!self.active.is_running() && self.saved.is_some());
                Err(format!(
                    "Could not save: {e}. {}{next}",
                    if self.active.is_running() {
                        "Previous wallpaper restored."
                    } else {
                        "Renderer stopped. No replacement is running."
                    }
                ))
            }
        }
    }
    fn report(&mut self, id: u64, text: String, quiet_event: bool) -> Report {
        Report {
            restored_bundle: self.restored.as_ref().and_then(|_| {
                match &self.saved.as_ref()?.profile.single()?.engine {
                    store::Engine::PaperToy {
                        content: store::PaperToyContent::Bundle { snapshot, .. },
                        ..
                    } => Some(snapshot.clone()),
                    _ => None,
                }
            }),
            restored: self.restored.take(),
            restored_pipes: self.restored_pipes.take(),
            restored_drop: self.restored_drop.take(),
            restored_paperx: self.restored_paperx.take(),
            restored_brightness: self.restored_brightness.take(),
            restored_beat_clock: self.restored_beat_clock.take(),
            confirmed_apply: self.confirmed_apply.take(),
            ..self.status_report(id, text, quiet_event)
        }
    }
    fn status_report(&mut self, id: u64, text: String, quiet_event: bool) -> Report {
        let microphone_prompt = self.microphone_prompt.as_ref().and_then(|(token, c)| {
            let (audio, name) = if let Ok(s) = crate::drop::settings(&c.profile.engine) {
                (s.audio, "MilkDrop")
            } else if let store::Engine::Pipes { audio, .. } = &c.profile.engine {
                (*audio, "3D Pipes")
            } else if let store::Engine::PaperX { settings } = &c.profile.engine {
                (settings.audio_mode, crate::paperx::TITLE)
            } else {
                let g = wire::shader(&c.profile).ok()?;
                (g.audio, g.shader_path)
            };
            Some((
                *token,
                audio,
                format!("{name} on {}", c.profile.selected_output.label()),
            ))
        });
        let clock_status = self.clock_status();
        // Full and progress reports also replace the UI's clock status. Compare
        // the next idle sample to what we reported, not to the last idle sample.
        self.last_clock_status.clone_from(&clock_status);
        Report {
            control_completion: None,
            save_progress: false,
            save_stop: None,
            microphone_prompt,
            running_audio: self
                .current_audio_owner()
                .or(self.active.shared())
                .and_then(OwnedRenderer::audio),
            meter_renderer: self.meter_renderer(),
            clock_status,
            clock_only: false,
            wallpaper_profile: self.saved.as_ref().map(|saved| saved.profile.clone()),
            wallpaper_v3: self.saved.as_ref().is_some_and(SavedProfile::is_v3),
            playlist: self.saved.as_ref().and_then(|s| s.playlist),
            running_outputs: self
                .active
                .named()
                .map(|(name, _)| name.clone())
                .chain(
                    self.active
                        .shared()
                        .into_iter()
                        .filter_map(|r| match r.output() {
                            DisplayTarget::Named(output) => Some(output.clone()),
                            DisplayTarget::All => None,
                        }),
                )
                .collect(),
            audio_output: self.current_audio_owner().and_then(|r| match r.output() {
                DisplayTarget::Named(output) => Some(output.clone()),
                DisplayTarget::All => None,
            }),
            id,
            text,
            has_saved_wallpaper: self.saved.is_some(),
            saved_drop: self
                .saved
                .as_ref()
                .and_then(|saved| saved.profile.single())
                .is_some_and(|profile| matches!(profile.engine, store::Engine::Drop { .. })),
            saved_pipes: self
                .saved
                .as_ref()
                .and_then(|saved| saved.profile.single())
                .is_some_and(|profile| matches!(profile.engine, store::Engine::Pipes { .. })),
            waiting_apply: self
                .waiting
                .as_ref()
                .or_else(|| self.microphone_prompt.as_ref().map(|(_, c)| c))
                .and_then(|c| c.apply_id),
            retry: self.retry,
            playback: if self.active.is_running() {
                Playback::Running
            } else if self.paused {
                Playback::Paused
            } else {
                Playback::Idle
            },
            quiet: self.quiet(),
            quiet_epoch: self.quiet.epoch,
            quiet_event,
            ..Default::default()
        }
    }
    pub fn run(mut self, inbox: Receiver<Job>, mut emit: impl FnMut(Report)) {
        let mut inbox = Inbox {
            incoming: inbox,
            ready: VecDeque::new(),
        };
        let mut id = 0;
        let mut next_watch = Instant::now() + QUIET_POLL;
        while !self.stop.load(Ordering::Acquire) {
            if let Some(text) = self.manual_screensaver.poll() {
                emit(Report {
                    text,
                    manual_screensaver: true,
                    ..Default::default()
                });
            }
            let job = inbox.recv_timeout(
                self.meter_wait()
                    .min(next_watch.saturating_duration_since(Instant::now())),
            );
            if self.stop.load(Ordering::Acquire) {
                break;
            }
            if job.as_ref().is_ok_and(|job| {
                self.job_touches_meter(job) && !job.stops_playback(self.quiet.epoch)
            }) {
                // Never leave an enabled stream across a trial or a blocking
                // save, even if visibility changes while the job is running.
                let disabled = self.disable_meter(&mut inbox);
                if let Some(text) = self.reconcile_quiet() {
                    emit(self.report(id, text, true));
                } else if let Err(text) = disabled {
                    emit(self.report(id, text, false));
                }
                if self.stop.load(Ordering::Acquire) {
                    break;
                }
            }
            let text = match job {
                Ok(Job(
                    _,
                    action @ (Action::StartScreensaverNow(_) | Action::StartPaperXScreensaver(_)),
                    quiet_epoch,
                )) => {
                    if let Some(text) = self.refresh_quiet() {
                        emit(self.report(id, text, true));
                    }
                    let text = self
                        .start_screensaver_now(action, quiet_epoch)
                        .unwrap_or_else(|e| e);
                    emit(Report {
                        text,
                        manual_screensaver: true,
                        ..Default::default()
                    });
                    continue;
                }
                Ok(Job(_, Action::UseAsScreensaver(path), _)) => {
                    // A save has its own status and must not retag unsolicited
                    // renderer events as replies to the screensaver action.
                    if let Some(text) = self.refresh_quiet() {
                        emit(self.report(id, text, true));
                    }
                    let text = save_screensaver(&self.dir, &path).unwrap_or_else(|e| e);
                    emit(Report {
                        text,
                        screensaver: true,
                        ..Default::default()
                    });
                    continue;
                }
                Ok(Job(_, Action::SetScreensaverEnabled(enabled), _)) => {
                    // Like saving the selection, this must not retag wallpaper reports.
                    let text = self.set_screensaver_enabled(enabled).unwrap_or_else(|e| e);
                    emit(Report {
                        text,
                        screensaver: true,
                        screensaver_enabled: Some(self.screensaver_enabled()),
                        ..Default::default()
                    });
                    continue;
                }
                Ok(job) => {
                    id = job.0;
                    let is_control = matches!(&job.1, Action::Control(..));
                    let result = self.work_reporting(job, &mut emit).unwrap_or_else(|e| e);
                    // Quiet persistence can fail, but an interrupted renderer
                    // cannot be revived or reported as running in that case.
                    if self
                        .active
                        .shared()
                        .and_then(OwnedRenderer::papertoy)
                        .is_some_and(Renderer::meter_aborted)
                    {
                        self.take_renderer();
                        self.paused = self.saved.is_some();
                    }
                    if is_control {
                        continue;
                    }
                    result
                }
                Err(RecvTimeoutError::Timeout) => {
                    let loss = if Instant::now() >= next_watch {
                        next_watch = Instant::now() + QUIET_POLL;
                        if self.refresh_screensaver_enabled() {
                            emit(Report {
                                screensaver_enabled: Some(self.screensaver_enabled()),
                                ..Default::default()
                            });
                        }
                        if let Some(text) = self.refresh_quiet() {
                            emit(self.report(id, text, true));
                            continue;
                        }
                        if let Some(text) = self.watch_independent() {
                            if let Some(quiet) = self.refresh_quiet() {
                                emit(self.report(id, quiet, true));
                                continue;
                            }
                            emit(self.report(id, text, false));
                        }
                        let loss = self
                            .active
                            .shared_mut()
                            .map(|r| r.poll_output_lost(&mut self.quiet.guard(&self.dir)));
                        if let Some(text) = self.reconcile_quiet() {
                            emit(self.report(id, text, true));
                            continue;
                        }
                        match loss {
                            Some(Ok(true)) => Some(self.output_lost()),
                            Some(Err(e)) => Some(self.lost(e)),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let status = loss
                        .map(|text| (text, false))
                        .or_else(|| self.idle_meter(&mut inbox));
                    if status.is_none()
                        && let Some(report) = self.idle_clock(id)
                    {
                        emit(report);
                    }
                    match status {
                        Some((text, true)) => {
                            emit(self.report(id, text, true));
                            continue;
                        }
                        Some((text, false)) => text,
                        None => continue,
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let text = if self.retry && text.starts_with("Renderer stopped:") {
                format!("{text} Retry to reload the saved profile.")
            } else {
                text
            };
            emit(self.report(id, text, false));
        }
        self.stop_renderers();
        self.manual_screensaver.shutdown();
    }
}

fn telemetry_guard<'a>(
    quiet: &'a mut QuietWatch,
    dir: &'a Path,
    inbox: &'a mut Inbox,
) -> impl FnMut() -> io::Result<()> + 'a {
    let epoch = quiet.epoch;
    let mut next_quiet = Instant::now();
    move || {
        if inbox.stop_pending(epoch) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "playback stop pending",
            ));
        }
        let now = Instant::now();
        if now >= next_quiet {
            quiet.refresh(dir, true);
            next_quiet = now + METER_QUIET_POLL;
        }
        if quiet.epoch != epoch || quiet.state.blocks_playback() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Quiet mode changed",
            ));
        }
        Ok(())
    }
}
