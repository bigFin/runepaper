mod control;
mod milkdrop;
mod performance;
mod xscreen;

pub(super) struct Search(Vec<String>);

impl Search {
    pub(super) fn new(query: &str) -> Self {
        use unicode_casefold::UnicodeCaseFold;
        Self(
            query
                .split_whitespace()
                .map(|word| word.case_fold().collect())
                .collect(),
        )
    }

    pub(super) fn matches<'a>(&self, fields: impl IntoIterator<Item = &'a str>) -> bool {
        use unicode_casefold::UnicodeCaseFold;
        if self.0.is_empty() {
            return true;
        }
        let fields: Vec<String> = fields
            .into_iter()
            .map(|f| f.case_fold().collect())
            .collect();
        self.0
            .iter()
            .all(|word| fields.iter().any(|f| f.contains(word)))
    }
}
pub(crate) use milkdrop::DropDraft;
pub(crate) use performance::Performance;
pub(crate) use xscreen::Draft as PaperXDraft;

use crate::catalog::{Command, Listing};
use crate::controller::{
    Action, Controller, Job, Playback, Quiet, Report, ShaderSource, SharedShader, name,
    playlist_microphone, playlist_playing,
};
use crate::favorites::{self, Favorites};
use crate::live_preview::{Document, Frame, Generation, Mode};
use crate::render_preferences::{Policy, Store, Wallpaper};
use crate::scenes::Scenes;
use crate::screensaver::ScreensaverState;
use crate::updater::{self, Request as UpdateRequest, UpdateState};
use crate::validator::{self, Request, StillPreview};
use papertoy_profile_store::{
    AudioMode, AudioRecipe, AudioSettings, ConfirmedProfile, DisplayTarget, Engine, PipesCamera,
    PipesFinish, PipesJoints, PipesTheme, Playlist, PlaylistSource, RenderPreferences,
    WallpaperProfile,
};
use rune::tok::{space, type_};
use rune::{Cx, El, LiveRegion, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Kit, SegmentedControl, TextInput};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Sender, SyncSender},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum StatusKind {
    #[default]
    Notice,
    Pending,
    CancelMicrophonePending,
    PlaybackPending,
    PlaybackResult,
}
impl StatusKind {
    fn pending(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::PlaybackPending | Self::CancelMicrophonePending
        )
    }
    fn describes_playback(self) -> bool {
        matches!(self, Self::PlaybackPending | Self::PlaybackResult)
    }
}

pub(super) struct Folds {
    hardware: bool,
    audio: bool,
}
impl Default for Folds {
    fn default() -> Self {
        Self {
            hardware: true,
            audio: true,
        }
    }
}

pub(super) struct BrightnessDraft(pub(super) rune::TextEdit);
impl Default for BrightnessDraft {
    fn default() -> Self {
        Self(rune::TextEdit::new(
            papertoy_profile_store::FULL_BRIGHTNESS.to_string(),
        ))
    }
}
impl BrightnessDraft {
    pub(super) fn percent(&self) -> Result<u8, &'static str> {
        let text = &self.0.text;
        let value = text
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
            .ok_or("Enter a whole brightness percentage from 0 to 100.")?;
        papertoy_profile_store::validate_brightness(value)?;
        Ok(value)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Preference {
    Target,
    Render,
    Overrides,
    Audio,
    Brightness,
}
type PreferenceEdits = [u64; 5];

#[derive(Clone, Copy)]
pub(super) enum AudioEdit {
    Mode,
    Effects,
    DropMode,
    PipesMode,
    PaperXMode,
}
type AudioEdits = [u64; 5];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Workspace {
    #[default]
    Local,
    Community,
    Shadertoy,
    Import,
    LocalGlsl,
    Pipes,
    Drop,
    PaperX,
}

impl Workspace {
    fn is_native(self) -> bool {
        matches!(self, Self::Pipes | Self::Drop | Self::PaperX)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Wallpaper,
    AppSettings,
    Experimental,
}

pub(super) struct MeterGeometry {
    viewport: rune::Live<[f32; 4]>,
    bars: rune::Live<[f32; 4]>,
}

impl Default for MeterGeometry {
    fn default() -> Self {
        Self {
            viewport: rune::Live::new([0.; 4]),
            bars: rune::Live::new([0.; 4]),
        }
    }
}

#[derive(Default)]
pub(super) struct PreferenceDraftState {
    current: PreferenceEdits,
    confirmed: PreferenceEdits,
    submitted: std::collections::BTreeMap<u64, PreferenceEdits>,
}

pub(super) struct PipesDraft {
    theme: PipesTheme,
    joints: PipesJoints,
    camera: PipesCamera,
    finish: PipesFinish,
    wireframe: bool,
    glow: bool,
    audio: AudioMode,
    audio_app: rune::TextEdit,
    beat_clock: crate::audio_editor::BeatClockDraft,
    seed: rune::TextEdit,
    speed: rune::TextEdit,
    camera_speed: rune::TextEdit,
    radius: rune::TextEdit,
    pulse: rune::TextEdit,
    pipe_count: rune::TextEdit,
    rate: rune::TextEdit,
    output: DisplayTarget,
    touched: bool,
}

#[derive(Default)]
pub(super) struct MonitorDraft {
    source_generation: u64,
    audio_edits: AudioEdits,
    workspace: Workspace,
    pipes: PipesDraft,
    drop: DropDraft,
    paperx: xscreen::Draft,
    shader: Option<PathBuf>,
    confirmed: Option<PathBuf>,
    bundle: Option<papertoy_profile_store::BundleRef>,
    confirmed_output: Option<String>,
    explicit: bool,
    editor: crate::editor::Editor,
    display: crate::displays::Draft,
    policy: Policy,
    brightness: BrightnessDraft,
    audio: AudioMode,
    recipe: AudioRecipe,
    audio_draft: crate::audio_editor::Draft,
    beat_clock: crate::audio_editor::BeatClockDraft,
    audio_editor: crate::audio_editor::Editor,
}

#[derive(Clone, PartialEq, Eq)]
enum MonitorAudio {
    PaperToy(AudioSettings),
    Drop(AudioMode, Option<String>),
    Pipes(AudioMode, Option<String>),
    PaperX(AudioMode, Option<String>),
}

pub(super) struct MonitorSubmission {
    copied_source: Option<CopiedSource>,
    audio: BTreeMap<String, (Option<MonitorAudio>, AudioEdits)>,
}

struct CopiedSource {
    target: String,
    connector: String,
    generation: u64,
    path: PathBuf,
    bundle: Option<papertoy_profile_store::BundleRef>,
}
impl Default for PipesDraft {
    fn default() -> Self {
        Self {
            theme: PipesTheme::Classic,
            joints: PipesJoints::Classic,
            camera: Default::default(),
            finish: Default::default(),
            wireframe: false,
            glow: false,
            audio: Default::default(),
            audio_app: Default::default(),
            beat_clock: Default::default(),
            seed: Default::default(),
            speed: Default::default(),
            camera_speed: Default::default(),
            radius: Default::default(),
            pulse: Default::default(),
            pipe_count: Default::default(),
            rate: Default::default(),
            output: DisplayTarget::All,
            touched: false,
        }
    }
}
impl PipesDraft {
    fn from_profile(profile: &ConfirmedProfile) -> Option<Self> {
        let Engine::Pipes {
            theme,
            joints,
            seed,
            speed,
            pipe_count,
            camera,
            camera_speed,
            radius,
            finish,
            wireframe,
            glow,
            pulse,
            audio,
            ref audio_app,
            beat_clock,
        } = profile.engine
        else {
            return None;
        };
        fn field(value: Option<impl ToString>) -> rune::TextEdit {
            rune::TextEdit::new(value.map_or_else(String::new, |v| v.to_string()))
        }
        Some(Self {
            theme,
            joints,
            camera,
            finish,
            wireframe,
            glow,
            audio,
            audio_app: rune::TextEdit::new(audio_app.clone().unwrap_or_default()),
            beat_clock: beat_clock.into(),
            seed: field(seed),
            speed: field(speed),
            camera_speed: field((!camera_speed.is_one()).then_some(camera_speed)),
            radius: field((!radius.is_one()).then_some(radius)),
            pulse: field((!pulse.is_zero()).then_some(pulse)),
            pipe_count: field(pipe_count),
            rate: field(profile.render.fps_cap),
            output: profile.selected_output.clone(),
            touched: false,
        })
    }
    pub fn with_output(output: Option<DisplayTarget>) -> Self {
        Self {
            output: output.unwrap_or(DisplayTarget::All),
            ..Self::default()
        }
    }
    fn engine(&self) -> Result<Engine, &'static str> {
        self.engine_for(true)
    }

    pub(super) fn engine_for(&self, live: bool) -> Result<Engine, &'static str> {
        let seed = if self.seed.text.is_empty() {
            None
        } else {
            Some(
                self.seed
                    .text
                    .parse()
                    .ok()
                    .filter(|_| self.seed.text.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or(
                        "Enter a whole seed from 0 to 18446744073709551615, or leave it blank.",
                    )?,
            )
        };
        let speed = self.speed.text.trim();
        let speed = if speed.is_empty() {
            None
        } else {
            Some(
                speed
                    .parse::<f64>()
                    .ok()
                    .filter(|v| (0.25..=4.0).contains(v))
                    .and_then(|v| papertoy_profile_store::DropNumber::try_from(v).ok())
                    .ok_or("Enter a speed from 0.25 to 4, or leave it blank.")?,
            )
        };
        let pipe_count = self.pipe_count.text.trim();
        let pipe_count = if pipe_count.is_empty() {
            None
        } else {
            Some(
                pipe_count
                    .parse::<u8>()
                    .ok()
                    .filter(|v| (1..=8).contains(v))
                    .ok_or("Enter a pipe count from 1 to 8, or leave it blank.")?,
            )
        };
        let beat_clock = if live {
            self.beat_clock.settings()?
        } else {
            Default::default()
        };
        fn number(
            field: &rune::TextEdit,
            range: std::ops::RangeInclusive<f64>,
            default: papertoy_profile_store::DropNumber,
            error: &'static str,
        ) -> Result<papertoy_profile_store::DropNumber, &'static str> {
            let raw = field.text.trim();
            if raw.is_empty() {
                return Ok(default);
            }
            raw.parse::<f64>()
                .ok()
                .filter(|v| range.contains(v))
                .and_then(|v| papertoy_profile_store::DropNumber::try_from(v).ok())
                .ok_or(error)
        }
        Ok(Engine::Pipes {
            theme: self.theme,
            joints: self.joints,
            seed,
            speed,
            pipe_count,
            camera: self.camera,
            camera_speed: number(
                &self.camera_speed,
                0.25..=4.,
                papertoy_profile_store::DropNumber::one(),
                "Enter a camera speed from 0.25 to 4, or leave it blank.",
            )?,
            radius: number(
                &self.radius,
                0.5..=2.,
                papertoy_profile_store::DropNumber::one(),
                "Enter a pipe radius from 0.5 to 2, or leave it blank.",
            )?,
            finish: self.finish,
            wireframe: self.wireframe,
            glow: self.glow,
            pulse: number(
                &self.pulse,
                0.0..=2.,
                Default::default(),
                "Enter a pipe pulse from 0 to 2, or leave it blank.",
            )?,
            audio: if live { self.audio } else { AudioMode::Off },
            audio_app: live
                .then(|| crate::audio_app::name(self.audio, &self.audio_app))
                .flatten(),
            beat_clock,
        })
    }
    fn profile(&self) -> Result<ConfirmedProfile, &'static str> {
        let fps_cap = if self.rate.text.is_empty() {
            None
        } else {
            Some(
                self.rate
                    .text
                    .parse()
                    .ok()
                    .filter(|v| {
                        (1..=360).contains(v) && self.rate.text.bytes().all(|b| b.is_ascii_digit())
                    })
                    .ok_or("Enter an FPS cap from 1 to 360, or leave it blank.")?,
            )
        };
        Ok(ConfirmedProfile {
            engine: self.engine()?,
            selected_output: self.output.clone(),
            render: RenderPreferences {
                fps_cap,
                ..Default::default()
            },
            overrides: Default::default(),
        })
    }
}

#[derive(Default)]
pub struct Settings {
    pub(crate) performance: Performance,
    pub(super) file_drop_notice: String,
    pub(super) file_drop_pending: bool,
    pub(super) pipes_search: rune::TextEdit,
    pub profile_dir: PathBuf,
    pub pipes_renderer: Option<PathBuf>,
    pub drop_renderer: Option<PathBuf>,
    pub updater: Option<PathBuf>,
    pub update_worker: Option<SyncSender<UpdateRequest>>,
    pub(super) update_state: UpdateState,
    pub(super) last_update_check: Option<Instant>,
    pub(super) restart_notice: String,
    pub(crate) drop_starters: Option<Vec<crate::drop::Starter>>,
    pub(super) mashup_export_pending: bool,
    pub(super) mashup_export_notice: String,
    pub(super) milk2_export_pending: bool,
    pub(super) milk2_export_notice: String,
    pub(super) drop_live_notice: String,
    pub(super) drop_live_job: Option<u64>,
    pub(crate) drop_draft: DropDraft,
    pub(crate) paperx_renderer: Option<PathBuf>,
    pub(crate) paperx_catalog: Option<Result<Vec<crate::paperx::Hack>, String>>,
    pub(crate) paperx_draft: xscreen::Draft,
    pub(crate) glsl_import: crate::glsl_import::Panel,
    pub(crate) glsl_import_activity: crate::glsl_import::Activity,
    pub(super) pipes: PipesDraft,
    pub(super) workspace: Workspace,
    pub(super) page: Page,
    pub(super) community: crate::community::Browser,
    pub(super) common_import: crate::common_import::Panel,
    pub shadertoy: crate::shadertoy::Browser,
    pub(super) folds: Folds,
    pub(super) library_search: rune::TextEdit,
    pub(super) favorites: Favorites,
    pub(super) favorites_worker: Option<favorites::SaveQueue>,
    pub(super) favorites_notice: String,
    pub(super) scenes: Scenes,
    pub(super) scenes_worker: Option<favorites::SaveQueue<crate::scenes::SceneWrite>>,
    pub(super) scene_name: rune::TextEdit,
    pub(super) scenes_open: bool,
    pub(super) scenes_notice: String,
    pub(super) playlist_clock: Option<Sender<Option<Instant>>>,
    pub(super) playlist_deadline: std::cell::Cell<Option<Instant>>,
    pub(super) playlist_launcher: Option<Playlist>,
    pub(super) playlist_cursor: Option<String>,
    pub(super) playlist_open: bool,
    pub(super) playlist_notice: String,
    pub(super) library_favorites_only: bool,
    pub(super) editor: crate::editor::Editor,
    pub validator: Option<SyncSender<Request>>,
    pub preview_enabled: bool,
    pub live_preview: Option<crate::live_preview::Control>,
    pub(super) live_generation: Option<Arc<Generation>>,
    pub(super) native_preview_fallback: bool,
    pub(super) native_preview_pausing: bool,
    pub(super) native_preview_hidden: bool,
    pub(super) still_only: bool,
    pub(super) test_beat: bool,
    pub(super) meter: Option<[rune::Pixels; 4]>,
    pub(super) live_meter: crate::live_meter::Demand,
    pub(super) meter_renderer: Option<u64>,
    pub(super) clock_status: Vec<(DisplayTarget, u16, crate::wire::ClockState)>,
    pub(super) live_meter_opt_in: bool,
    pub(super) meter_window_visible: bool,
    pub(super) meter_panel_visible: bool,
    pub(super) meter_geometry: MeterGeometry,
    pub(super) window_open: bool,
    pub(super) preview_request: Option<Arc<StillPreview>>,
    pub(super) still_attempt: Option<Arc<StillPreview>>,
    pub(super) still_submitted: bool,
    pub(super) preview_needs_choice: bool,
    pub(super) preview_image: Option<rune::Pixels>,
    pub(super) preview_notice: String,
    pub(super) screensaver_notice: String,
    pub(super) screensaver_pending: bool,
    pub(super) screensaver_toggle_notice: String,
    pub(super) manual_screensaver_notice: String,
    pub(super) manual_screensaver: crate::screensaver::Manual,
    pub(super) screensaver_settings: crate::screensaver_settings::Draft,
    pub(super) lock_export: crate::lock_export::Export,
    pub(super) video_export: crate::video_export::Studio,
    pub(super) saved_shader_notice: String,
    pub(super) copy_request: Option<Arc<PathBuf>>,
    pub(super) copy_focus: bool,
    pub(super) copy_notice: String,
    pub(super) preserve_empty_draft: bool,
    pub(super) brightness_open: bool,
    pub(super) brightness: BrightnessDraft,
    pub output: Option<DisplayTarget>,
    pub(super) per_monitor: bool,
    pub(super) saved_wallpaper: Option<papertoy_profile_store::WallpaperProfile>,
    pub(super) wallpaper_v3: bool,
    pub(super) running_outputs: std::collections::BTreeSet<String>,
    pub(super) audio_output: Option<String>,
    pub(super) monitor_drafts: std::collections::BTreeMap<String, MonitorDraft>,
    pub(super) shared_draft: Option<MonitorDraft>,
    pub(super) shared_shader_snapshot: Option<SharedShader>,
    pub(super) confirmed_output: Option<String>,
    pub(super) draft_clock: u64,
    pub(super) source_generation: u64,
    pub(super) audio_edits: AudioEdits,
    pub(super) monitor_submissions: BTreeMap<u64, MonitorSubmission>,
    pub(super) pending_meter: Option<(u64, u64)>,
    pub outputs: Vec<String>,
    pub output_sizes: std::collections::BTreeMap<String, [u32; 2]>,
    pub display_draft: crate::displays::Draft,
    pub render_preferences: Store,
    pub render_policy: Policy,
    pub shader_preferences: crate::shader_preferences::Editor,
    pub override_drafts: std::collections::BTreeMap<String, crate::displays::Draft>,
    pub editing_overrides: bool,
    pub editing_name: Option<String>,
    pub audio: AudioMode,
    pub recipe: AudioRecipe,
    pub supports_wallpaper_audio: bool,
    pub audio_preferences: crate::audio_preferences::Store,
    pub(crate) audio_apps: crate::audio_app::Discovery,
    pub audio_draft: crate::audio_editor::Draft,
    pub(crate) beat_clock: crate::audio_editor::BeatClockDraft,
    pub audio_editor: crate::audio_editor::Editor,
    pub(super) preference_draft: PreferenceDraftState,
    pub(super) listing: Arc<Listing>,
    pub tidelines_still: Option<rune::Pixels>,
    pub emblem_pixels: Option<rune::Pixels>,
    pub emblem: Option<crate::emblem::EmblemHandle>,
    pub library: PathBuf,
    pub folders: crate::folders::Folders,
    pub(super) draft: Option<PathBuf>,
    pub(super) confirmed_shader: Option<PathBuf>,
    pub(super) confirmed_bundle: Option<papertoy_profile_store::BundleRef>,
    pub(super) draft_explicit: bool,
    pub catalog_worker: Option<Sender<Command>>,
    pub worker: Option<SyncSender<Job>>,
    pub stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub quit_workers: Option<std::sync::mpsc::Receiver<()>>,
    pub session_endpoint: Option<Arc<crate::session::Primary>>,
    pub tray: Option<crate::tray::TrayHandle>,
    pub(super) tray_editor_dirty: std::cell::Cell<bool>,
    #[cfg(test)]
    pub(super) tray_menu_observer: Option<std::cell::RefCell<Vec<rune::TrayItem>>>,
    pub status: String,
    pub(super) status_kind: StatusKind,
    pub(super) playback_focused: bool,
    pub generation: u64,
    pub retry: bool,
    pub playback: Playback,
    pub(super) has_saved_wallpaper: bool,
    pub running_audio: Option<AudioMode>,
    pub microphone_prompt: Option<(u64, AudioMode, String)>,
    pub(super) save_stop: Option<crate::controller::SaveStop>,
    pub(super) invalidated_prompt: Option<u64>,
    pub quiet: Quiet,
    pub screensaver_enabled: ScreensaverState,
    pub(super) quiet_epoch: u64,
    pub(super) quiet_starting: bool,
    pub login: crate::login::Login,
    pub login_notice: String,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaylistItem<'a> {
    Scene(&'a WallpaperProfile),
    Local(&'a Path),
    Community(&'a str, &'static str),
}

// This absolute path is provenance in the saved shader snapshot, not a file
// to read or create. Keep it separate from actual Library paths so two items
// with the same name (or even the same source bytes) remain distinguishable.
const PLAYLIST_COMMUNITY_ORIGIN: &str = "/.runepaper-community";

impl PlaylistItem<'_> {
    fn origin(self) -> Option<PathBuf> {
        match self {
            Self::Scene(_) => None,
            Self::Local(path) => Some(path.into()),
            Self::Community(id, _) => Some(
                Path::new(PLAYLIST_COMMUNITY_ORIGIN)
                    .join(format!("{id}.{}", crate::community::extension(id))),
            ),
        }
    }
}

impl Settings {
    fn file_dropped(&mut self, paths: &[PathBuf], _: &mut Tx) {
        if self.file_drop_pending {
            self.file_drop_notice = "A dropped file is already being checked.".into();
            return;
        }
        let [path] = paths else {
            self.file_drop_notice = "Drop one .milk, .milk2, .glsl or .frag file at a time.".into();
            return;
        };
        if self.editor.open
            || self.workspace == Workspace::LocalGlsl
            || self.workspace == Workspace::Import
            || self.folders.open
        {
            self.file_drop_notice =
                "Close the current editor, import form or folder dialog before dropping a file."
                    .into();
            return;
        }
        let work = crate::file_drop::Work {
            path: path.clone(),
            presets: self.library.join("milkdrop-imports"),
            paperdrop: self.drop_renderer.clone(),
        };
        self.file_drop_pending = self
            .validator
            .as_ref()
            .is_some_and(|worker| worker.try_send(Request::FileDrop(work)).is_ok());
        self.file_drop_notice = if self.file_drop_pending {
            "Checking dropped file…"
        } else {
            "Validator unavailable or busy. Try dropping the file again."
        }
        .into();
    }

    pub(super) fn finish_file_drop(
        &mut self,
        tx: &mut Tx,
        result: Result<crate::file_drop::Import, String>,
    ) {
        self.file_drop_pending = false;
        if self.editor.open
            || self.workspace == Workspace::LocalGlsl
            || self.workspace == Workspace::Import
            || self.folders.open
        {
            self.file_drop_notice =
                "Drop not loaded because another editor or import form is open.".into();
            return;
        }
        use crate::file_drop::Import;
        match result {
            Err(message) => self.file_drop_notice = message,
            Ok(Import::Glsl(path, bytes)) => {
                self.switch_page(Page::Wallpaper);
                crate::glsl_import::dropped(self, tx, path, bytes);
                self.file_drop_notice =
                    "GLSL checked. Choose a name and save it to Local. Wallpaper unchanged.".into();
            }
            Ok(Import::Milk(path, milk2)) => {
                self.switch_page(Page::Wallpaper);
                self.switch_workspace(Workspace::Drop);
                milkdrop::load_dropped(self, path, milk2);
                self.file_drop_notice =
                    "Preset checked and loaded into the MilkDrop draft. Wallpaper unchanged."
                        .into();
            }
        }
    }
    pub fn maybe_check_updates(&mut self) -> bool {
        self.updater.is_some()
            && self.quiet == Quiet::Off
            && !self.quiet_starting
            && self
                .last_update_check
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(30 * 60))
            && self.request_update(UpdateRequest::Check)
    }

    fn request_update(&mut self, request: UpdateRequest) -> bool {
        if self.updater.is_none()
            || self.update_state.busy()
            || (matches!(request, UpdateRequest::Install)
                && !matches!(self.update_state, UpdateState::Available(_)))
        {
            return false;
        }
        self.restart_notice.clear();
        if matches!(request, UpdateRequest::Check) {
            self.last_update_check = Some(Instant::now());
        }
        self.update_state = if self
            .update_worker
            .as_ref()
            .is_some_and(|worker| worker.try_send(request).is_ok())
        {
            match request {
                UpdateRequest::Check => UpdateState::Checking,
                UpdateRequest::Install => UpdateState::Updating,
            }
        } else {
            UpdateState::Error("Updater worker is unavailable.".into())
        };
        true
    }

    pub fn update_finished(&mut self, request: UpdateRequest, state: UpdateState) {
        if matches!(request, UpdateRequest::Check) || !matches!(state, UpdateState::Error(_)) {
            self.last_update_check = Some(Instant::now());
        }
        self.update_state = state;
    }

    fn install_update(&mut self, _: &mut Tx) {
        self.request_update(UpdateRequest::Install);
    }

    fn restart_for_update(&mut self, tx: &mut Tx) {
        if self.request_update_restart() {
            tx.quit();
        }
    }

    // Return true only when a successful standalone handoff asks us to quit.
    fn request_update_restart(&mut self) -> bool {
        let Some(bin) = self.updater.as_deref() else {
            return false;
        };
        if !matches!(self.update_state, UpdateState::RestartReady(_)) {
            return false;
        }
        if self.editor.dirty() {
            self.restart_notice = "You have unsaved shader edits. Save or discard them in the Code Editor before restarting.".into();
            return false;
        }
        if self
            .shared_draft
            .iter()
            .chain(self.monitor_drafts.values())
            .any(|draft| draft.editor.dirty())
        {
            self.restart_notice = "You have unsaved shader edits in another wallpaper draft. Return to that draft and save or discard them before restarting.".into();
            return false;
        }
        self.restart_notice.clear();
        match updater::restart(bin) {
            Ok(updater::Restart::Queued) => {
                // Systemd owns shutdown now. Exiting can tear down the service
                // cgroup before the queued restart is delivered.
                self.update_state = UpdateState::Restarting;
                false
            }
            Ok(updater::Restart::Standalone) => true,
            Err(error) => {
                let message = format!("Could not restart RunePaper: {error}");
                self.restart_notice = message.clone();
                self.update_state = UpdateState::Error(message);
                false
            }
        }
    }

    fn take_monitor_draft(&mut self) -> MonitorDraft {
        if self.workspace == Workspace::LocalGlsl {
            self.switch_workspace(Workspace::Local);
        }
        MonitorDraft {
            source_generation: std::mem::take(&mut self.source_generation),
            audio_edits: std::mem::take(&mut self.audio_edits),
            workspace: std::mem::take(&mut self.workspace),
            pipes: std::mem::take(&mut self.pipes),
            drop: std::mem::take(&mut self.drop_draft),
            paperx: std::mem::take(&mut self.paperx_draft),
            shader: self.draft.take(),
            confirmed: self.confirmed_shader.take(),
            bundle: self.confirmed_bundle.take(),
            confirmed_output: self.confirmed_output.take(),
            explicit: std::mem::take(&mut self.draft_explicit),
            editor: std::mem::take(&mut self.editor),
            display: std::mem::take(&mut self.display_draft),
            policy: std::mem::take(&mut self.render_policy),
            brightness: std::mem::take(&mut self.brightness),
            audio: std::mem::take(&mut self.audio),
            recipe: std::mem::take(&mut self.recipe),
            audio_draft: std::mem::take(&mut self.audio_draft),
            beat_clock: std::mem::take(&mut self.beat_clock),
            audio_editor: std::mem::take(&mut self.audio_editor),
        }
    }

    fn install_monitor_draft(&mut self, d: MonitorDraft) {
        self.source_generation = d.source_generation;
        self.audio_edits = d.audio_edits;
        self.workspace = d.workspace;
        self.pipes = d.pipes;
        self.drop_draft = d.drop;
        self.paperx_draft = d.paperx;
        self.draft = d.shader;
        self.confirmed_shader = d.confirmed;
        self.confirmed_bundle = d.bundle;
        self.confirmed_output = d.confirmed_output;
        self.draft_explicit = d.explicit;
        self.editor = d.editor;
        self.display_draft = d.display;
        self.render_policy = d.policy;
        self.brightness = d.brightness;
        self.audio = d.audio;
        self.recipe = d.recipe;
        self.audio_draft = d.audio_draft;
        self.beat_clock = d.beat_clock;
        self.audio_editor = d.audio_editor;
        self.editing_overrides = false;
        self.editing_name = None;
        if let Some(output) = &self.output {
            self.pipes.output = output.clone();
            self.drop_draft.output = output.clone();
            self.paperx_draft.output = output.clone();
        }
        self.reset_preview();
        self.sync_editor(false);
        self.sync_live_preview();
    }

    pub(super) fn monitor_profile(&self, output: &str) -> Option<ConfirmedProfile> {
        use papertoy_profile_store::WallpaperProfile;
        match self.saved_wallpaper.as_ref()? {
            WallpaperProfile::Independent { assignments, .. } => {
                assignments.get(output).map(|a| a.launch(output))
            }
            WallpaperProfile::LegacyNamed(p)
                if p.selected_output == DisplayTarget::Named(output.into()) =>
            {
                Some(p.clone())
            }
            _ => None,
        }
    }

    fn monitor_draft_from(profile: ConfirmedProfile, source: Option<String>) -> MonitorDraft {
        let mut draft = MonitorDraft {
            display: profile.render.into(),
            policy: Policy::Override,
            ..Default::default()
        };
        match profile.engine {
            Engine::PaperToy {
                content,
                brightness,
                audio,
            } => {
                match content {
                    papertoy_profile_store::PaperToyContent::Glsl { shader_path, .. } => {
                        draft.confirmed = Some(shader_path.into())
                    }
                    papertoy_profile_store::PaperToyContent::Bundle { origin, snapshot } => {
                        draft.confirmed = Some(origin.into());
                        draft.bundle = Some(snapshot);
                    }
                }
                draft.confirmed_output = source;
                draft.brightness = BrightnessDraft(rune::TextEdit::new(brightness.to_string()));
                draft.audio = audio.mode;
                draft.recipe = audio.recipe;
                draft.audio_draft = audio.controls.into();
                draft.audio_draft.audio_app =
                    rune::TextEdit::new(audio.audio_app.unwrap_or_default());
                draft.beat_clock = audio.beat_clock.into();
            }
            Engine::Pipes { .. } => {
                draft.workspace = Workspace::Pipes;
                draft.pipes = PipesDraft::from_profile(&profile).expect("Pipes profile");
            }
            Engine::Drop { .. } => {
                draft.workspace = Workspace::Drop;
                draft.drop = DropDraft::from_profile(profile).unwrap_or_default();
            }
            Engine::PaperX { settings } => {
                draft.workspace = Workspace::PaperX;
                draft.paperx = xscreen::Draft::new(settings, profile.selected_output);
            }
        }
        draft
    }

    pub(super) fn edit_monitor(&mut self, output: String) {
        if self.apply_pending() || self.microphone_prompt.is_some() {
            return;
        }
        if self.per_monitor && self.output == Some(DisplayTarget::Named(output.clone())) {
            return;
        }
        let old = self.output.clone();
        let draft = self.take_monitor_draft();
        if !self.per_monitor {
            self.shared_draft = Some(draft);
        } else if let Some(DisplayTarget::Named(old)) = old {
            self.monitor_drafts.insert(old, draft);
        }
        self.per_monitor = true;
        self.output = Some(DisplayTarget::Named(output.clone()));
        let d = self
            .monitor_drafts
            .remove(&output)
            .or_else(|| {
                self.monitor_profile(&output)
                    .map(|p| Self::monitor_draft_from(p, Some(output.clone())))
            })
            .unwrap_or_default();
        self.install_monitor_draft(d);
    }

    pub(super) fn edit_shared(&mut self) {
        if self.per_monitor {
            if self.apply_pending() || self.microphone_prompt.is_some() {
                return;
            }
            let d = self.take_monitor_draft();
            if let Some(DisplayTarget::Named(output)) = self.output.take() {
                self.monitor_drafts.insert(output, d);
            }
            self.per_monitor = false;
            self.output = Some(DisplayTarget::All);
            let mut d = self.shared_draft.take().unwrap_or_default();
            let stale = d.confirmed.is_some()
                && self.shared_snapshot_required()
                && self.saved_shared_snapshot().is_none();
            if stale {
                d.confirmed = None;
                d.bundle = None;
                d.confirmed_output = None;
                d.editor = Default::default();
                self.preserve_empty_draft = true;
            }
            self.install_monitor_draft(d);
            if stale {
                self.status(SharedShader::MISSING.into());
            }
        } else {
            if self.output != Some(DisplayTarget::All) {
                self.edit_preference(Preference::Target);
                self.output = Some(DisplayTarget::All);
            }
            self.pipes.output = DisplayTarget::All;
            self.drop_draft.output = DisplayTarget::All;
            self.paperx_draft.output = DisplayTarget::All;
        }
    }

    fn shared_snapshot_required(&self) -> bool {
        !self.per_monitor
            && matches!(
                self.saved_wallpaper,
                Some(papertoy_profile_store::WallpaperProfile::Independent { .. })
            )
    }

    fn saved_shared_snapshot(&self) -> Option<&SharedShader> {
        let snapshot = self.shared_shader_snapshot.as_ref()?;
        snapshot
            .resolve(self.saved_wallpaper.as_ref()?)
            .map(|_| snapshot)
    }

    pub(super) fn copy_monitor(&mut self, source: String) {
        if self.apply_pending() || self.microphone_prompt.is_some() {
            return;
        }
        let Some(mut profile) = self.monitor_profile(&source) else {
            return;
        };
        profile.engine.disable_audio();
        profile.engine.disable_beat_clock();
        let mut draft = Self::monitor_draft_from(profile, Some(source));
        let generation = self.next_draft_generation();
        draft.source_generation = generation;
        draft.audio_edits = [generation; 5];
        self.install_monitor_draft(draft);
    }

    fn next_draft_generation(&mut self) -> u64 {
        self.draft_clock += 1;
        self.draft_clock
    }

    fn active_monitor(&self) -> Option<&str> {
        match (&self.output, self.per_monitor) {
            (Some(DisplayTarget::Named(key)), true) => Some(key),
            _ => None,
        }
    }

    fn confirmed_monitor_audio(&self, key: &str) -> Option<MonitorAudio> {
        match self.confirmed_monitor_engine(key)? {
            Engine::PaperToy { audio, .. } => Some(MonitorAudio::PaperToy(audio.clone())),
            Engine::Drop { settings } => Some(MonitorAudio::Drop(
                settings.audio,
                settings.audio_app.clone(),
            )),
            Engine::Pipes {
                audio, audio_app, ..
            } => Some(MonitorAudio::Pipes(*audio, audio_app.clone())),
            Engine::PaperX { settings } => Some(MonitorAudio::PaperX(
                settings.audio_mode,
                settings.audio_app.clone(),
            )),
        }
    }

    fn confirmed_monitor_engine(&self, key: &str) -> Option<&Engine> {
        let papertoy_profile_store::WallpaperProfile::Independent { assignments, .. } =
            self.saved_wallpaper.as_ref()?
        else {
            return None;
        };
        Some(&assignments.get(key)?.engine)
    }

    fn monitor_submission(&self, action: &Action) -> Option<MonitorSubmission> {
        if !matches!(
            action,
            Action::PerMonitor(_)
                | Action::MoveAudio(_)
                | Action::CopyShared
                | Action::RemoveAssignment(_)
        ) {
            return None;
        }
        let active = self.active_monitor();
        let copied_source = match action {
            Action::PerMonitor(inner) => match inner.as_ref() {
                Action::Apply(
                    ShaderSource::ConfirmedOn(source),
                    DisplayTarget::Named(target),
                    ..,
                ) if active == Some(target) => {
                    self.confirmed_shader.as_ref().map(|path| CopiedSource {
                        target: target.clone(),
                        connector: source.clone(),
                        generation: self.source_generation,
                        path: path.clone(),
                        bundle: self.confirmed_bundle.clone(),
                    })
                }
                _ => None,
            },
            _ => None,
        };
        let target = if let Action::PerMonitor(inner) = action {
            match inner.as_ref() {
                Action::Apply(_, output, ..) => Some(output.label()),
                Action::ApplyDrop(p) | Action::ApplyPipes(p) => Some(p.selected_output.label()),
                Action::ApplyPaperX(p) => Some(p.selected_output.label()),
                _ => None,
            }
        } else {
            None
        };
        let mut audio = BTreeMap::new();
        if let Some(papertoy_profile_store::WallpaperProfile::Independent { assignments, .. }) =
            &self.saved_wallpaper
        {
            for key in assignments
                .keys()
                .filter(|key| Some(key.as_str()) != target)
            {
                let edits = if active == Some(key) {
                    self.audio_edits
                } else {
                    self.monitor_drafts
                        .get(key)
                        .map_or([0; 5], |draft| draft.audio_edits)
                };
                audio.insert(key.clone(), (self.confirmed_monitor_audio(key), edits));
            }
        }
        Some(MonitorSubmission {
            copied_source,
            audio,
        })
    }

    fn acknowledge_monitor(&mut self, submission: MonitorSubmission) {
        let active = self.active_monitor().map(str::to_owned);
        use papertoy_profile_store::PaperToyContent;
        if let Some(CopiedSource {
            target,
            connector,
            generation,
            path,
            bundle,
        }) = submission.copied_source
            && let Some(Engine::PaperToy { content, .. }) = self.confirmed_monitor_engine(&target)
            && match content {
                PaperToyContent::Glsl { shader_path, .. } => {
                    bundle.is_none() && path == std::path::Path::new(shader_path)
                }
                PaperToyContent::Bundle { origin, snapshot } => {
                    bundle.as_ref() == Some(snapshot) && path == std::path::Path::new(origin)
                }
            }
        {
            let binding = if active.as_ref() == Some(&target) {
                Some((&mut self.confirmed_output, self.source_generation))
            } else {
                self.monitor_drafts
                    .get_mut(&target)
                    .map(|d| (&mut d.confirmed_output, d.source_generation))
            };
            if let Some((output, current)) = binding
                && current == generation
                && output.as_ref() == Some(&connector)
            {
                *output = Some(target);
            }
        }
        for (key, (before, submitted)) in submission.audio {
            let after = self.confirmed_monitor_audio(&key);
            let Some(after) = after.filter(|value| Some(value) != before.as_ref()) else {
                continue;
            };
            if active.as_ref() == Some(&key) {
                let [mode, effects, drop_mode, pipes_mode, paperx_mode] = self.audio_edits;
                match after {
                    MonitorAudio::PaperToy(a) => {
                        if mode == submitted[AudioEdit::Mode as usize] {
                            self.audio = a.mode;
                            self.audio_editor.clear_modes();
                        }
                        if effects == submitted[AudioEdit::Effects as usize] {
                            self.recipe = a.recipe;
                            let app = std::mem::take(&mut self.audio_draft.audio_app);
                            self.audio_draft = a.controls.into();
                            self.audio_draft.audio_app = app;
                            self.beat_clock = a.beat_clock.into();
                            self.audio_editor.clear_effects();
                        }
                        if mode == submitted[AudioEdit::Mode as usize] {
                            self.audio_draft.audio_app =
                                rune::TextEdit::new(a.audio_app.unwrap_or_default());
                        }
                    }
                    MonitorAudio::Drop(mode, app)
                        if drop_mode == submitted[AudioEdit::DropMode as usize] =>
                    {
                        self.drop_draft.set_audio_intent(mode, app)
                    }
                    MonitorAudio::Pipes(mode, app)
                        if pipes_mode == submitted[AudioEdit::PipesMode as usize] =>
                    {
                        self.pipes.audio = mode;
                        self.pipes.audio_app = rune::TextEdit::new(app.unwrap_or_default());
                    }
                    MonitorAudio::PaperX(mode, app)
                        if paperx_mode == submitted[AudioEdit::PaperXMode as usize] =>
                    {
                        self.paperx_draft.set_audio_intent(mode, app);
                    }
                    _ => (),
                }
            } else if let Some(draft) = self.monitor_drafts.get_mut(&key) {
                let [mode, effects, drop_mode, pipes_mode, paperx_mode] = draft.audio_edits;
                match after {
                    MonitorAudio::PaperToy(a) => {
                        if mode == submitted[AudioEdit::Mode as usize] {
                            draft.audio = a.mode;
                            draft.audio_editor.clear_modes();
                        }
                        if effects == submitted[AudioEdit::Effects as usize] {
                            draft.recipe = a.recipe;
                            let app = std::mem::take(&mut draft.audio_draft.audio_app);
                            draft.audio_draft = a.controls.into();
                            draft.audio_draft.audio_app = app;
                            draft.beat_clock = a.beat_clock.into();
                            draft.audio_editor.clear_effects();
                        }
                        if mode == submitted[AudioEdit::Mode as usize] {
                            draft.audio_draft.audio_app =
                                rune::TextEdit::new(a.audio_app.unwrap_or_default());
                        }
                    }
                    MonitorAudio::Drop(mode, app)
                        if drop_mode == submitted[AudioEdit::DropMode as usize] =>
                    {
                        draft.drop.set_audio_intent(mode, app)
                    }
                    MonitorAudio::Pipes(mode, app)
                        if pipes_mode == submitted[AudioEdit::PipesMode as usize] =>
                    {
                        draft.pipes.audio = mode;
                        draft.pipes.audio_app = rune::TextEdit::new(app.unwrap_or_default());
                    }
                    MonitorAudio::PaperX(mode, app)
                        if paperx_mode == submitted[AudioEdit::PaperXMode as usize] =>
                    {
                        draft.paperx.set_audio_intent(mode, app);
                    }
                    _ => (),
                }
            }
        }
    }

    fn send_wallpaper(&mut self, action: Action) {
        self.send_gui_apply(if self.per_monitor {
            Action::PerMonitor(Box::new(action))
        } else {
            action
        });
    }

    pub(super) fn apply_intent(&self) -> Option<(Quiet, u64)> {
        (self.quiet != Quiet::Unavailable && !self.quiet_starting)
            .then_some((self.quiet, self.quiet_epoch))
    }

    pub(super) fn save_apply_label(&self) -> &'static str {
        if self.quiet == Quiet::On {
            "Save & Apply (exit Quiet)"
        } else {
            "Save & Apply"
        }
    }

    fn send_gui_apply(&mut self, action: Action) {
        if self.apply_pending() || self.microphone_prompt.is_some() {
            return;
        }
        match self.apply_intent() {
            Some((Quiet::On, _)) if action.can_exit_quiet() => {
                self.send(Action::ExitQuietThen(Box::new(action)))
            }
            Some((Quiet::Off, _)) => self.send(action),
            _ => (),
        }
    }
    pub(super) fn switch_page(&mut self, next: Page) {
        if self.page != next {
            if self.page == Page::Wallpaper {
                self.community.cancel_apply();
                self.shadertoy.pause_validation();
                self.common_import.cancel_pending();
                self.glsl_import.cancel();
                self.copy_focus = false;
            }
            self.page = next;
            self.folders.open = false;
            self.meter_panel_visible = false;
            self.meter_geometry.viewport.set([0.; 4]);
            self.meter_geometry.bars.set([0.; 4]);
            self.reset_preview();
            self.sync_editor(false);
            self.sync_live_preview();
        }
    }

    pub(super) fn switch_workspace(&mut self, next: Workspace) {
        if self.workspace == next
            || (next == Workspace::Pipes && self.pipes_renderer.is_none())
            || (next == Workspace::Drop && self.drop_renderer.is_none())
        {
            return;
        }
        if self.workspace.is_native() || next.is_native() {
            self.invalidate_microphone_prompt();
        }
        if next == Workspace::Drop {
            self.drop_draft.touched = true;
            if !self.quiet.blocks_playback() && !self.quiet_starting {
                self.preview_needs_choice = false;
            }
        }
        if next == Workspace::Pipes {
            self.pipes.touched = true;
            if !self.quiet.blocks_playback() && !self.quiet_starting {
                self.preview_needs_choice = false;
            }
        }
        if next == Workspace::PaperX {
            self.invalidate_microphone_prompt();
            self.paperx_draft.touched = true;
            self.request_preview();
        }
        match self.workspace {
            Workspace::Community => self.community.leave(),
            Workspace::Shadertoy => self.shadertoy.leave(),
            Workspace::Import => self.common_import.leave(),
            Workspace::LocalGlsl => self.glsl_import.leave(),
            Workspace::Local | Workspace::Pipes | Workspace::Drop | Workspace::PaperX => (),
        }
        self.workspace = next;
        self.reset_preview();
        match next {
            Workspace::Shadertoy => crate::shadertoy::enter(self),
            Workspace::Local => self.sync_editor(false),
            _ => (),
        }
        self.sync_live_preview();
    }

    pub(super) fn import_apply_blocked(&self) -> Option<&'static str> {
        if self.page != Page::Wallpaper {
            Some("Return to Wallpaper before applying.")
        } else if self.editor.open && self.editor.dirty() {
            Some("Save or discard your Local edits before applying.")
        } else if self.quiet == Quiet::Unavailable {
            Some("Quiet mode status is unavailable. Check the profile directory before applying.")
        } else if self.quiet_starting {
            Some("Wait for Quiet mode to finish turning on.")
        } else if self.microphone_prompt.is_some() {
            Some("Confirm or cancel the microphone request first.")
        } else if self.apply_pending() {
            Some("Wait for the current wallpaper operation.")
        } else if self.output.is_none() {
            Some("Choose a display under Hardware & Displays in Local first.")
        } else {
            None
        }
    }

    pub(super) fn apply_import(&mut self, path: PathBuf, digest: blake3::Hash) {
        if self.import_apply_blocked().is_some() {
            return;
        }
        self.switch_workspace(Workspace::Local);
        self.library_search = Default::default();
        self.library_favorites_only = false;
        self.choose_shader(path.clone());
        self.apply_draft(Some((path, digest)));
    }

    pub(super) fn invalidate_microphone_prompt(&mut self) {
        if self.status_kind.pending() && self.status_kind != StatusKind::CancelMicrophonePending {
            self.invalidated_prompt = Some(self.generation);
        }
        if self.microphone_prompt.take().is_some() {
            self.send(Action::CancelMicrophone);
        }
    }
    pub(super) fn edit_preference(&mut self, field: Preference) {
        if matches!(field, Preference::Audio) {
            self.invalidate_microphone_prompt();
        }
        let edit = &mut self.preference_draft.current[field as usize];
        *edit = edit.wrapping_add(1);
    }

    pub(super) fn mark_audio_edit(&mut self, field: AudioEdit) {
        self.edit_preference(Preference::Audio);
        self.audio_edits[field as usize] = self.next_draft_generation();
    }

    fn preference_edited(&self, field: Preference) -> bool {
        self.preference_draft.current[field as usize]
            != self.preference_draft.confirmed[field as usize]
    }

    pub fn catalog_command(&self, command: Command) {
        if let Some(tx) = &self.catalog_worker {
            let _ = tx.send(command);
        }
    }
    pub fn refresh(&mut self, listing: Arc<Listing>) -> bool {
        if listing.epoch != self.folders.epoch || self.listing == listing {
            return false;
        }
        if self.draft.is_none() && self.confirmed_shader.is_none() && !self.preserve_empty_draft {
            self.draft = listing.picker_files().next().cloned();
        }
        self.listing = listing;
        self.sync_editor(false);
        self.sync_live_preview();
        true
    }
    pub fn reset_preview(&mut self) {
        if let Some(live) = &self.live_preview {
            live.set(None);
        }
        self.live_generation = None;
        self.native_preview_fallback = false;
        self.meter = None;
        self.still_attempt = None;
        self.still_submitted = false;
        if let Some(request) = &self.preview_request {
            request.cancel();
        }
        self.preview_image = None;
        self.preview_notice.clear();
    }
    pub fn preview_window_closed(&mut self) {
        if self.microphone_prompt.is_some() {
            self.send(Action::CancelMicrophone);
        }
        self.window_open = false;
        self.set_meter_window_visible(false);
        if !self.workspace.is_native() {
            self.switch_workspace(Workspace::Local);
        }
        self.copy_request = None;
        self.copy_focus = false;
        self.reset_preview();
        self.sync_emblem();
    }
    pub(super) fn sync_editor(&mut self, focus: bool) {
        if !self.window_open
            || self.folders.open
            || self.page != Page::Wallpaper
            || self.workspace != Workspace::Local
        {
            return;
        }
        let available = self.available().cloned();
        if self.editor.open {
            if self.editor.dirty()
                || !self.editor.is_copy()
                || available
                    .as_ref()
                    .is_some_and(|path| self.editor.matches(path))
            {
                return;
            }
            self.editor = Default::default();
        }
        let Some(path) = available else {
            self.copy_request = None;
            self.copy_focus = false;
            self.copy_notice.clear();
            return;
        };
        if crate::bundle::path(&path) {
            self.copy_request = None;
            self.copy_focus = false;
            self.copy_notice =
                "PaperToy bundle · Read-only. The GLSL editor opens text shaders only.".into();
            return;
        }
        if self.editor.matches(&path) {
            self.editor.open |= focus;
            return;
        }
        self.editor = Default::default();
        if self.copy_request.as_deref() == Some(&path) {
            self.copy_focus |= focus;
            return;
        }
        if self.catalog_worker.is_some() {
            // Prefetch the snapshot for Move, even when the editor is closed.
            // Only an explicit request may open/focus the editor on reply.
            let path = Arc::new(path);
            self.copy_request = Some(path.clone());
            self.copy_focus = focus;
            self.copy_notice = "Loading shader source…".into();
            self.catalog_command(Command::EditCopy(path));
        }
    }
    pub(super) fn choose_shader(&mut self, path: PathBuf) {
        self.invalidate_microphone_prompt();
        self.source_generation = self.next_draft_generation();
        self.copy_request = None;
        self.copy_focus = false;
        self.copy_notice.clear();
        self.reset_preview();
        self.draft = Some(path);
        self.draft_explicit = true;
        self.confirmed_shader = None;
        self.confirmed_bundle = None;
        self.confirmed_output = None;
        if !self.per_monitor {
            self.shared_shader_snapshot = None;
        }
        self.editor = Default::default();
        self.sync_editor(false);
        self.request_preview();
    }
    pub(super) fn mark_shader_saved(&mut self, path: PathBuf) {
        self.invalidate_microphone_prompt();
        self.source_generation = self.next_draft_generation();
        self.saved_shader_notice = format!(
            "Saved {}. Wallpaper unchanged.",
            path.file_name().unwrap_or_default().to_string_lossy(),
        );
        // The next explicit Apply should use the Library version, not the old
        // confirmed bytes. Saving alone never changes the confirmed profile.
        self.draft = Some(path);
        self.draft_explicit = true;
        self.confirmed_shader = None;
        self.confirmed_bundle = None;
        self.confirmed_output = None;
        if !self.per_monitor {
            self.shared_shader_snapshot = None;
        }
        self.reset_preview();
        self.sync_live_preview();
    }
    pub(super) fn select_imported_shader(&mut self, path: PathBuf) {
        self.switch_workspace(Workspace::Local);
        self.library_search = Default::default();
        self.library_favorites_only = false;
        if self.listing.epoch == self.folders.epoch {
            let files = &mut Arc::make_mut(&mut self.listing).files;
            if let Err(index) = files.binary_search(&path) {
                files.insert(index, path.clone());
            }
        }
        self.choose_shader(path);
        self.saved_shader_notice = format!(
            "Saved {}. Wallpaper unchanged.",
            self.draft
                .as_ref()
                .and_then(|p| p.file_name())
                .unwrap_or_default()
                .to_string_lossy()
        );
        self.sync_live_preview();
        self.catalog_command(Command::Open);
    }
    pub(super) fn mark_shader_removed(&mut self, recovery: &std::path::Path) {
        self.saved_shader_notice = format!(
            "Moved to {}. Show hidden folders in the file browser to restore it. Wallpaper unchanged.",
            recovery.display(),
        );
        self.copy_request = None;
        self.copy_focus = false;
        self.copy_notice.clear();
        self.reset_preview();
        self.catalog_command(Command::Open);
    }
    pub(crate) fn request_preview(&mut self) {
        if !self.quiet.blocks_playback() && !self.quiet_starting {
            self.preview_needs_choice = false;
        }
        self.sync_live_preview();
    }
    fn suspend_previews(&mut self) {
        self.reset_preview();
    }
    fn previews_suppressed(&self) -> bool {
        self.quiet.blocks_playback() || self.quiet_starting || self.preview_needs_choice
    }
    fn preview_target(&self) -> Option<(Document, Option<&[u8]>)> {
        match self.workspace {
            Workspace::Shadertoy => return self.shadertoy.preview(),
            Workspace::Community => return self.community.preview(),
            Workspace::Import | Workspace::LocalGlsl => return None,
            Workspace::PaperX => {
                return Some((
                    Document::PaperX(
                        self.paperx_renderer.clone()?,
                        self.paperx_draft.preview_engine(),
                        self.paperx_draft.test_beat,
                    ),
                    None,
                ));
            }
            Workspace::Pipes => {
                return Some((
                    Document::Pipes(
                        self.pipes_renderer.clone()?,
                        self.pipes.engine_for(false).ok()?,
                    ),
                    None,
                ));
            }
            Workspace::Drop => {
                return Some((
                    Document::Drop(
                        self.drop_renderer.clone()?,
                        self.drop_draft.engine(true).ok()?,
                    ),
                    None,
                ));
            }
            Workspace::Local => (),
        }
        if let Some(snapshot) = &self.confirmed_bundle
            && !self.editor.open
        {
            return Some((
                Document::Snapshot(self.profile_dir.clone(), snapshot.clone()),
                None,
            ));
        }
        self.editor
            .preview_source(self.available())
            .map(|(document, source)| (document, Some(source.as_bytes())))
            .or_else(|| {
                self.available()
                    .map(|path| (Document::Library(path.clone()), None))
            })
    }
    pub(super) fn refresh_test_beat(&mut self) {
        if self.test_beat {
            self.sync_live_preview();
        }
    }
    fn preview_mode(&self, document: &Document) -> Result<Mode, String> {
        if !self.test_beat || document.is_native() {
            return Ok(Mode::Silent);
        }
        let path = match document {
            Document::Library(path) => Some(path.as_path()),
            Document::Snapshot(..) => self.selected().map(PathBuf::as_path),
            _ => None,
        };
        let (_, recipe, controls, brightness) = self.preview_draft(path)?;
        let params = crate::wire::encode_render_params(brightness, recipe, controls);
        Ok(Mode::TestBeat {
            params_hex: params.iter().map(|b| format!("{b:02x}")).collect(),
            channel0: controls.bind_audio_channel0 && !matches!(document, Document::Snapshot(..)),
        })
    }
    pub fn sync_live_preview(&mut self) {
        // Source edits (including undo/format), saves, discards, and draft
        // switches all settle here. Only republish on a dirty-state change.
        self.sync_editor_tray();
        self.sync_meter_demand();
        let native = self.workspace.is_native();
        let target = if (native
            || self
                .live_preview
                .as_ref()
                .is_some_and(|live| live.supports_glsl))
            && !self.still_only
            && self.preview_visible()
        {
            self.preview_target()
        } else {
            None
        };
        let mut invalid = None;
        let target = target.and_then(|(document, source)| {
            let mode = match self.preview_mode(&document) {
                Ok(mode) => mode,
                Err(message) => {
                    invalid = Some(message);
                    // Keep the last valid settings through an incomplete numeric edit.
                    self.live_generation
                        .as_ref()
                        .filter(|g| {
                            g.document == document && matches!(g.mode, Mode::TestBeat { .. })
                        })?
                        .mode
                        .clone()
                }
            };
            Some((document, source, mode))
        });
        let next = self.live_preview.as_ref().and_then(|live| live.set(target));
        let unchanged = match (&self.live_generation, &next) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            let same_document = self
                .live_generation
                .as_ref()
                .zip(next.as_ref())
                .is_some_and(|(old, new)| old.document == new.document);
            self.live_generation = next;
            self.native_preview_fallback = false;
            self.still_attempt = None;
            self.still_submitted = false;
            if let Some(request) = &self.preview_request {
                request.cancel();
            }
            if !same_document {
                self.preview_image = None;
            }
            if !same_document || !self.test_beat {
                self.meter = None;
            }
            self.preview_notice = if native && self.live_generation.is_some() {
                "Starting animated preview…".into()
            } else if self.test_beat && self.live_generation.is_some() {
                "Preparing test beat…".into()
            } else if same_document {
                "Updating silent live preview…".into()
            } else if self.live_generation.is_some() {
                "Starting silent live preview…".into()
            } else {
                String::new()
            };
        }
        if self.live_generation.is_none()
            && let Some(message) = invalid
        {
            self.preview_notice = message;
        }
        self.sync_still_preview();
    }
    pub fn live_frame(
        &mut self,
        generation: Arc<Generation>,
        frame: Result<Frame, String>,
    ) -> bool {
        if !self
            .live_generation
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &generation))
        {
            return false;
        }
        match frame {
            Ok(Frame { pixels, meter }) => {
                let notice = if let Some([_, bass, mid, treble, beat, ..]) = meter {
                    // Update the same retained surfaces as the shader. No tree
                    // rebuild or live-region announcement on a meter tick.
                    let bars = self
                        .meter
                        .get_or_insert_with(|| std::array::from_fn(|_| rune::Pixels::new()));
                    crate::live_meter::draw(bars, [bass, mid, treble, beat]);
                    "Test beat · 124 BPM · Simulated audio · No audio captured. Wallpaper unchanged."
                } else if matches!(generation.document, Document::Drop(..)) {
                    self.meter = None;
                    "Live preview · Simulated audio · No audio captured. Wallpaper unchanged."
                } else {
                    self.meter = None;
                    "Live preview · Silent; wallpaper unchanged."
                };
                let rebuild = self.preview_image.is_none() || self.preview_notice != notice;
                self.preview_image
                    .get_or_insert_with(rune::Pixels::new)
                    .set(validator::PREVIEW_WIDTH, validator::PREVIEW_HEIGHT, pixels);
                if rebuild {
                    self.preview_notice = notice.into();
                }
                rebuild
            }
            Err(message) => {
                if generation.document.is_native() && self.validator.is_some() {
                    self.native_preview_fallback = true;
                    self.sync_still_preview();
                    return true;
                }
                self.preview_notice = if self.preview_image.is_some() {
                    format!("{message} Showing the previous frame.")
                } else {
                    message
                };
                true
            }
        }
    }
    fn preview_visible(&self) -> bool {
        !self.previews_suppressed()
            && self.window_open
            && !self.folders.open
            && self.page == Page::Wallpaper
            && (!self.workspace.is_native()
                || (self.playback != Playback::Paused
                    && !self.native_preview_pausing
                    && !self.native_preview_hidden))
    }
    pub(super) fn set_native_preview_visible(&mut self, visible: bool) {
        self.native_preview_hidden = !visible;
        if self.workspace.is_native() {
            self.sync_live_preview();
        }
    }
    pub(super) fn sync_still_preview(&mut self) {
        if self.page == Page::Wallpaper && self.workspace == Workspace::Shadertoy {
            self.shadertoy.submit_validation(self.validator.as_ref());
        }
        let target = if self.preview_visible()
            && ((self.workspace.is_native()
                && (self.live_preview.is_none()
                    || self.still_only
                    || self.native_preview_fallback))
                || (self.preview_enabled && (self.still_only || self.live_preview.is_none())))
        {
            self.preview_target()
        } else {
            None
        };
        let unchanged = match (&self.still_attempt, &target) {
            (Some(old), Some((document, source))) => old.matches(document, *source),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            if let Some(request) = &self.preview_request {
                request.cancel();
            }
            let same_document = self
                .still_attempt
                .as_ref()
                .zip(target.as_ref())
                .is_some_and(|(old, (document, _))| &old.document == document);
            self.still_attempt =
                target.map(|(document, source)| Arc::new(StillPreview::new(document, source)));
            if !same_document {
                self.preview_image = None;
                // Switching to Live already set the notice for the new worker.
                if self.live_generation.is_none() {
                    self.preview_notice.clear();
                }
            }
            self.still_submitted = false;
        }
        if self.still_submitted || self.preview_request.is_some() {
            return;
        }
        let Some(request) = self.still_attempt.clone() else {
            return;
        };
        if self
            .validator
            .as_ref()
            .is_some_and(|worker| worker.try_send(Request::Preview(request.clone())).is_ok())
        {
            self.preview_request = Some(request);
            self.still_submitted = true;
            self.preview_notice = if self.native_preview_fallback {
                "Animated preview unavailable. Rendering a still…"
            } else {
                "Rendering a silent preview…"
            }
            .into();
        }
    }
    pub fn preview_finished(
        &mut self,
        request: Arc<StillPreview>,
        result: Result<Vec<u8>, String>,
    ) {
        if !self
            .preview_request
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &request))
        {
            return;
        }
        self.preview_request = None;
        if request.cancelled()
            || !self
                .still_attempt
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &request))
        {
            self.sync_still_preview();
            return;
        }
        match result {
            Ok(bytes) => {
                self.preview_image = Some(rune::Pixels::from_rgba(
                    validator::PREVIEW_WIDTH,
                    validator::PREVIEW_HEIGHT,
                    bytes,
                ));
                self.preview_notice = "Preview ready. Silent still; wallpaper unchanged.".into();
            }
            Err(message) => {
                self.preview_notice = if self.preview_image.is_some() {
                    format!("{message} Showing the previous frame.")
                } else {
                    message
                };
            }
        }
    }
    pub(super) fn selected(&self) -> Option<&PathBuf> {
        self.draft.as_ref().or(self.confirmed_shader.as_ref())
    }
    pub(super) fn available(&self) -> Option<&PathBuf> {
        self.selected().filter(|p| {
            self.listing.epoch == self.folders.epoch && self.listing.files.binary_search(p).is_ok()
        })
    }
    pub(super) fn toggle_favorite(&mut self, id: String) {
        let result = self.favorites.toggle(id, |text| {
            #[cfg(test)]
            if self.favorites_worker.is_none() {
                return Favorites::save(&self.profile_dir, &text);
            }
            Self::queue_favorites(self.favorites_worker.as_mut(), text)
        });
        self.favorites_saved(result);
    }
    fn queue_favorites(
        worker: Option<&mut favorites::SaveQueue>,
        text: String,
    ) -> std::io::Result<()> {
        worker
            .ok_or_else(|| std::io::Error::other("Favorites worker is unavailable"))?
            .send(text)
    }
    pub(super) fn favorites_loaded(&mut self, loaded: Favorites) {
        let result = self.favorites.finish_load(loaded).and_then(|merged| {
            merged.map_or(Ok(()), |text| {
                Self::queue_favorites(self.favorites_worker.as_mut(), text)
            })
        });
        self.favorites_saved(result);
    }
    pub(super) fn favorites_saved(&mut self, result: std::io::Result<()>) {
        self.favorites_notice = result
            .err()
            .map_or_else(String::new, |e| format!("Could not save Favorites: {e}"));
        self.refresh_tray();
    }
    fn queue_scene(
        worker: Option<&mut favorites::SaveQueue<crate::scenes::SceneWrite>>,
        text: String,
    ) -> std::io::Result<()> {
        worker
            .ok_or_else(|| std::io::Error::other("Scenes worker is unavailable"))?
            .send(crate::scenes::SceneWrite::Snapshot(text))
    }

    pub(super) fn scenes_loaded(&mut self, loaded: Scenes) {
        let result = self.scenes.finish_load(loaded).and_then(|merged| {
            merged.map_or(Ok(()), |text| {
                Self::queue_scene(self.scenes_worker.as_mut(), text)
            })
        });
        if result.is_err() {
            self.scenes_saved(result);
        } else {
            self.refresh_tray();
        }
    }

    pub(super) fn scenes_saved(&mut self, result: std::io::Result<()>) {
        self.scenes_notice = result
            .err()
            .map_or_else(String::new, |error| error.to_string());
        self.refresh_tray();
    }

    pub(super) fn save_scene(&mut self) {
        let Some(wallpaper) = self.saved_wallpaper.clone() else {
            return;
        };
        let result = self
            .scenes
            .insert(&self.scene_name.text, wallpaper, |text| {
                Self::queue_scene(self.scenes_worker.as_mut(), text)
            });
        if result.is_ok() {
            self.scene_name = Default::default();
        }
        self.scenes_saved(result);
    }

    fn scene_apply_enabled(&self) -> bool {
        self.page == Page::Wallpaper
            && !self.folders.open
            && self.apply_intent().is_some()
            && self.scene_idle()
    }

    fn scene_idle(&self) -> bool {
        !self.apply_pending() && self.microphone_prompt.is_none() && !self.editor_blocks_scenes()
    }

    fn editor_blocks_scenes(&self) -> bool {
        self.editor.open && self.editor.dirty()
    }

    pub(super) fn sync_editor_tray(&self) {
        if self.tray_editor_dirty.get() != self.editor_blocks_scenes() {
            self.refresh_tray();
        }
    }

    pub(super) fn tray_scene_enabled(&self) -> bool {
        !self.quiet.blocks_playback()
            && !self.quiet_starting
            && !self.playback_switch_disabled()
            && self.scene_idle()
    }

    /// Return true when Settings should open for the controller's normal consent banner.
    pub(super) fn apply_tray_scene(&mut self, key: &str) -> bool {
        if !self.tray_scene_enabled() {
            return false;
        }
        let Some(wallpaper) = self.scenes.get(key).map(|scene| scene.wallpaper.clone()) else {
            return false;
        };
        let microphone = playlist_microphone(&wallpaper);
        let generation = self.generation;
        self.prepare_scene_apply();
        // Never wrap in ExitQuietThen. The controller also rejects stale Quiet epochs.
        self.send(Action::ApplyScene(wallpaper));
        microphone && self.generation != generation
    }

    fn prepare_scene_apply(&mut self) {
        self.community.cancel_apply();
        self.shadertoy.pause_validation();
        self.common_import.cancel_apply();
    }

    fn playlist(&self) -> Playlist {
        self.render_preferences
            .prefs
            .playlist
            .or(self.playlist_launcher)
            .unwrap_or_default()
    }

    fn edit_playlist(&mut self, edit: impl FnOnce(&mut Playlist)) {
        let mut next = self.playlist();
        edit(&mut next);
        if self.playlist() == next {
            return;
        }
        match self
            .render_preferences
            .save(|doc| doc.playlist = Some(next))
        {
            Ok(()) => {
                self.playlist_cursor = None;
                self.set_playlist_deadline(None);
                self.playlist_notice.clear();
            }
            Err(e) => self.playlist_notice = e,
        }
        self.refresh_tray();
    }

    fn playlist_entries(&self) -> impl Iterator<Item = (&str, PlaylistItem<'_>)> {
        let source = self.playlist().source;
        self.scenes
            .entries()
            .filter_map(move |(id, scene)| {
                (source == PlaylistSource::Scenes)
                    .then_some((id.as_str(), PlaylistItem::Scene(&scene.wallpaper)))
            })
            .chain(self.favorites.entries().filter_map(move |id| {
                if source != PlaylistSource::Favorites {
                    return None;
                }
                let item = if let Some(path) = id.strip_prefix("local:") {
                    let path = Path::new(path);
                    if !path.is_absolute()
                        || path.starts_with(PLAYLIST_COMMUNITY_ORIGIN)
                        || path.to_string_lossy().chars().any(char::is_control)
                    {
                        return None;
                    }
                    PlaylistItem::Local(path)
                } else {
                    let name = id.strip_prefix("community:")?;
                    PlaylistItem::Community(name, crate::community::favorite_source(name)?)
                };
                Some((id, item))
            }))
    }

    pub(super) fn playlist_next_enabled(&self) -> bool {
        playlist_playing(self.quiet, self.playback == Playback::Running)
            && self.tray_scene_enabled()
            && {
                let mut items = self.playlist_entries();
                items
                    .next()
                    .is_some_and(|(_, first)| items.any(|(_, item)| item != first))
            }
    }

    fn set_playlist_deadline(&self, deadline: Option<Instant>) {
        if self.playlist_deadline.replace(deadline) != deadline
            && let Some(clock) = &self.playlist_clock
        {
            let _ = clock.send(deadline);
        }
    }

    fn sync_playlist_clock(&self, now: Instant) {
        let config = self.playlist();
        if !config.enabled || !self.playlist_next_enabled() {
            self.set_playlist_deadline(None);
        } else if self.playlist_deadline.get().is_none() {
            self.set_playlist_deadline(Some(
                now + Duration::from_secs(u64::from(config.interval_minutes) * 60),
            ));
        }
    }

    pub(super) fn playlist_tick(&mut self, deadline: Instant, now: Instant) {
        if self.playlist_deadline.get() == Some(deadline) && now >= deadline {
            self.set_playlist_deadline(None);
            if self.playlist().enabled {
                self.playlist_next(true);
            }
            self.sync_playlist_clock(now);
        }
    }

    /// Same return contract as tray Scene recall: reveal the normal prompt.
    pub(super) fn playlist_next(&mut self, automatic: bool) -> bool {
        if !self.playlist_next_enabled() || self.stop.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        let Some((key, action, microphone)) = self.playlist_pick(automatic, false, None) else {
            return false;
        };
        self.prepare_scene_apply();
        let generation = self.generation;
        self.send(Action::PlaylistNext(Box::new(action), automatic));
        if generation == self.generation {
            return false;
        }
        self.playlist_cursor = Some(key);
        microphone
    }

    fn playlist_pick(
        &self,
        automatic: bool,
        backward: bool,
        monitor: Option<&str>,
    ) -> Option<(String, Action, bool)> {
        let wallpaper = self.saved_wallpaper.as_ref()?;
        let output = match wallpaper {
            WallpaperProfile::Independent { .. } => monitor
                .map(str::to_owned)
                .or_else(|| self.running_outputs.first().cloned())
                .map(DisplayTarget::Named),
            _ => wallpaper
                .single()
                .map(|p| p.selected_output.clone())
                .filter(|output| {
                    monitor.is_none_or(|monitor| output == &DisplayTarget::Named(monitor.into()))
                }),
        };
        let per_monitor = matches!(wallpaper, WallpaperProfile::Independent { .. });
        let spec = if let (
            WallpaperProfile::Independent { assignments, .. },
            Some(DisplayTarget::Named(output)),
        ) = (wallpaper, &output)
        {
            assignments.get(output).map(|a| a.launch(output))
        } else {
            wallpaper.single().cloned()
        };
        let current = |item: PlaylistItem<'_>| match item {
            PlaylistItem::Scene(scene) => monitor.map_or_else(
                || scene == wallpaper,
                |key| control::monitor_scene_matches(scene, wallpaper, key),
            ),
            favorite => spec
                .as_ref()
                .and_then(|s| crate::wire::shader(s).ok())
                .is_some_and(|s| favorite.origin().as_deref() == Some(Path::new(s.shader_path))),
        };
        let mut entries: Vec<_> = self.playlist_entries().collect();
        if backward {
            entries.reverse();
        }
        let anchor = self
            .playlist_cursor
            .as_deref()
            .filter(|_| monitor.is_none())
            .and_then(|key| entries.iter().position(|(id, _)| *id == key))
            .or_else(|| entries.iter().position(|(_, item)| current(*item)));
        let start = anchor.map_or(0, |i| i + 1);
        entries
            .iter()
            .cycle()
            .skip(start)
            .take(entries.len())
            .find_map(|(key, item)| {
                if current(*item) {
                    return None;
                }
                let (action, mic) = match item {
                    PlaylistItem::Scene(scene) => {
                        let mic = playlist_microphone(scene);
                        if automatic && mic {
                            return None;
                        }
                        (Action::ApplyScene((*scene).clone()), mic)
                    }
                    favorite => {
                        let origin = favorite.origin()?;
                        // Preserve audio preference lookup for a Community
                        // shader at its usual Local filename, not the marker.
                        let preferences_path = match favorite {
                            PlaylistItem::Community(id, _) => self
                                .library
                                .join(format!("{id}.{}", crate::community::extension(id))),
                            _ => origin.clone(),
                        };
                        let spec = spec.as_ref()?;
                        let mut global = self.audio_preferences.global().unwrap_or_default();
                        if per_monitor && let Ok(shader) = crate::wire::shader(spec) {
                            global.beat_clock = shader.beat_clock;
                        }
                        let item = self.audio_preferences.item(&preferences_path);
                        let (audio, recipe, controls) =
                            crate::audio_preferences::resolve(&global, &item);
                        let audio_app = crate::audio_preferences::resolve_app(&global, &item);
                        if automatic && audio.uses_microphone() {
                            return None;
                        }
                        let shader = match favorite {
                            PlaylistItem::Community(id, source) => {
                                if let Some(bytes) = crate::community::favorite_bundle(id) {
                                    ShaderSource::CommunityBundle(origin, bytes)
                                } else {
                                    ShaderSource::CommunityFavorite(origin, source)
                                }
                            }
                            _ => ShaderSource::Favorite(origin),
                        };
                        // Keep the running connector, render shape and brightness so
                        // compatible favorites use the existing managed shader trial.
                        let brightness = crate::wire::shader(spec).map_or(100, |s| s.brightness);
                        let action = Action::Apply(
                            shader,
                            output.clone()?,
                            spec.render,
                            audio,
                            recipe,
                            controls,
                            global.beat_clock,
                            spec.overrides.clone(),
                            audio_app,
                            brightness,
                        );
                        (
                            if per_monitor {
                                Action::PerMonitor(Box::new(action))
                            } else {
                                action
                            },
                            audio.uses_microphone(),
                        )
                    }
                };
                Some(((*key).to_owned(), action, mic))
            })
    }

    fn apply_scene(&mut self, key: &str) {
        if self.scene_apply_enabled()
            && let Some(scene) = self.scenes.get(key)
        {
            let wallpaper = scene.wallpaper.clone();
            self.prepare_scene_apply();
            self.send_gui_apply(Action::ApplyScene(wallpaper));
        }
    }
    fn status(&mut self, value: String) {
        self.set_status(StatusKind::Notice, value);
    }
    fn set_status(&mut self, kind: StatusKind, value: String) {
        self.status_kind = kind;
        self.sync_meter_demand();
        eprintln!("Papertoy: {value}");
        self.status = value;
        self.refresh_tray();
    }
    pub fn emblem_active(&self) -> bool {
        self.window_open && self.playback == Playback::Running && !self.quiet.blocks_playback()
    }
    pub fn sync_emblem(&self) {
        if let Some(emblem) = &self.emblem {
            emblem.set_active(self.emblem_active());
        }
    }
    pub fn apply_emblem_frame(&mut self, bytes: Vec<u8>, anim_generation: Option<u64>) {
        let allowed = match anim_generation {
            None => true,
            Some(generation) => {
                self.emblem_active()
                    && self
                        .emblem
                        .as_ref()
                        .is_some_and(|emblem| emblem.is_generation_current(generation))
            }
        };
        if allowed {
            self.emblem_pixels
                .get_or_insert_with(rune::Pixels::new)
                .set(
                    crate::emblem::EMBLEM_SIZE as u32,
                    crate::emblem::EMBLEM_SIZE as u32,
                    bytes,
                );
        }
    }
    pub fn refresh_tray(&self) {
        self.sync_playlist_clock(Instant::now());
        self.tray_editor_dirty.set(self.editor_blocks_scenes());
        #[cfg(test)]
        if let Some(observer) = &self.tray_menu_observer {
            observer.replace(self.tray_menu());
        }
        self.sync_emblem();
        if let Some(tray) = &self.tray {
            let quiet = self.quiet.status();
            let tooltip = if self.status.starts_with(quiet) {
                format!("Papertoy: {}", self.status)
            } else if self.status.is_empty() {
                format!("Papertoy: {quiet}")
            } else {
                format!("Papertoy: {quiet} {}", self.status)
            };
            tray.set_tooltip(crate::tray::tooltip(tooltip, self.live_microphone()));
            tray.set_menu(self.tray_menu());
            tray.set_spinning(self.playback == Playback::Running && !self.quiet.blocks_playback());
        }
    }
    pub(super) fn live_microphone(&self) -> Option<AudioMode> {
        self.running_audio.filter(|m| {
            m.uses_microphone()
                && self.playback == Playback::Running
                && !self.quiet.blocks_playback()
        })
    }
    pub(super) fn tray_menu(&self) -> Vec<rune::TrayItem> {
        let mut menu = crate::tray::audio_menu(
            self.playback,
            self.quiet,
            self.screensaver_enabled,
            self.playback_switch_disabled(),
            self.live_microphone().is_some(),
            self.save_stop.is_some(),
        );
        menu.insert(
            menu.len() - 2,
            rune::TrayItem::action("playlist-next", "Next in Playlist")
                .enabled(self.playlist_next_enabled()),
        );
        let mut scenes = crate::tray::scene_items(self).peekable();
        if scenes.peek().is_some() {
            // Keep the separator before Quit, and give Scenes their own group.
            let before_quit = menu.len() - 2;
            menu.splice(
                before_quit..before_quit,
                [rune::TrayItem::Separator].into_iter().chain(scenes),
            );
        }
        menu
    }
    fn pending(&self) -> bool {
        self.status_kind.pending() || self.screensaver_pending
    }
    pub(super) fn apply_pending(&self) -> bool {
        self.generation == 0
            || self.screensaver_pending
            || (self.status_kind.pending()
                && self.status_kind != StatusKind::CancelMicrophonePending)
    }
    pub(super) fn playback_switch_disabled(&self) -> bool {
        // A tray event can arrive before the initial draft request.
        // Don't let it displace the transaction that loads the saved revision.
        self.generation == 0 || self.pending()
    }
    pub fn toggle_quiet(&mut self) {
        if !self.playback_switch_disabled() || self.save_stop.is_some() {
            self.send(Action::SetQuiet(self.quiet != Quiet::On));
        }
    }
    fn can_resume_from_quiet(&self) -> bool {
        self.quiet == Quiet::On
            && self.playback != Playback::Running
            && self.has_saved_wallpaper
            && !self.quiet_starting
            && !self.playback_switch_disabled()
    }
    pub fn toggle_screensaver_enabled(&mut self) {
        if !self.playback_switch_disabled() {
            self.send(Action::SetScreensaverEnabled(
                self.screensaver_enabled == ScreensaverState::Disabled,
            ));
        }
    }
    pub fn start_screensaver_now(&mut self) {
        // Rune remembers its initial output list even in tray-only mode, but
        // it does not call on_displays until that list changes.
        let displays = rune::displays();
        if !displays.is_empty() {
            crate::displays::discover(&displays).install(self);
        }
        self.queue_screensaver(Action::StartScreensaverNow(self.outputs.clone()));
    }
    fn queue_screensaver(&mut self, action: Action) {
        if self.quiet.blocks_playback() || self.quiet_starting {
            self.manual_screensaver_notice = crate::screensaver::MANUAL_QUIET_NOTICE.into();
            return;
        }
        self.manual_screensaver_notice = if self.worker.as_ref().is_some_and(|worker| {
            worker
                .try_send(Job(self.generation, action, self.quiet_epoch))
                .is_ok()
        }) {
            "Starting screensaver…".into()
        } else {
            "Could not queue the screensaver. Try again in a moment.".into()
        };
    }
    pub fn send(&mut self, action: Action) {
        if let Action::ConfirmMicrophone(token) = &action
            && self
                .microphone_prompt
                .as_ref()
                .is_none_or(|p| p.0 != *token)
        {
            return;
        }
        let mut late_stop = false;
        let pausing = matches!(action, Action::Pause)
            || matches!(&action, Action::Control(inner, _, _) if matches!(**inner, Action::Pause));
        if matches!(action, Action::Pause | Action::SetQuiet(true))
            && let Some(stop) = self.save_stop.take()
        {
            let quiet = matches!(action, Action::SetQuiet(true));
            if stop.request(quiet) {
                if pausing {
                    self.suspend_native_preview_for_pause();
                }
                self.pending_meter = None;
                if quiet {
                    self.quiet_starting = true;
                    self.suspend_previews();
                }
                let message = if self.live_microphone().is_some() {
                    "Stopping microphone capture…"
                } else {
                    "Stopping wallpaper…"
                };
                self.set_status(StatusKind::Pending, message.into());
                return;
            }
            // The blocking operation already settled. Queue the click behind its reply.
            late_stop = true;
        }
        let apply_action = match &action {
            Action::ExitQuietThen(inner) => inner.as_ref(),
            Action::Control(inner, _, _) => inner.as_ref(),
            _ => &action,
        };
        let exit_quiet = matches!(action, Action::ExitQuietThen(_));
        let is_apply = apply_action.is_apply_submission();
        let is_shader_apply = matches!(apply_action, Action::Apply(..))
            || matches!(apply_action, Action::PerMonitor(inner) if matches!(**inner, Action::Apply(..)));
        if (matches!(action, Action::ResumeFromQuiet) && !self.can_resume_from_quiet())
            || (exit_quiet
                && (!apply_action.can_exit_quiet()
                    || self.quiet != Quiet::On
                    || self.quiet_starting))
            || (self.pending() && !late_stop && !(is_apply && !self.apply_pending()))
            || (self.quiet.blocks_playback()
                && ((is_apply && !exit_quiet)
                    || matches!(
                        action,
                        Action::Resume | Action::Retry | Action::ConfirmMicrophone(_)
                    )))
        {
            return;
        }
        let Some(worker) = &self.worker else { return };
        let Some(id) = self
            .generation
            .checked_add(1)
            .filter(|id| *id < crate::wire::METER_NAMESPACE)
        else {
            self.status("Request IDs exhausted. Restart Settings.".into());
            return;
        };
        let pending = match apply_action {
            Action::Pause | Action::Resume | Action::ResumeFromQuiet => StatusKind::PlaybackPending,
            Action::CancelMicrophone => StatusKind::CancelMicrophonePending,
            _ => StatusKind::Pending,
        };
        let screensaver_toggle = matches!(action, Action::SetScreensaverEnabled(_));
        let is_screensaver = screensaver_toggle || matches!(action, Action::UseAsScreensaver(_));
        let starting_quiet = matches!(action, Action::SetQuiet(true));
        let message = match action {
            Action::LoadDraft => "Reading saved wallpaper…",
            Action::SetQuiet(true) => "Turning on Quiet mode…",
            Action::SetQuiet(false) => "Turning off Quiet mode…",
            Action::ResumeFromQuiet => "Turning off Quiet mode and resuming wallpaper…",
            Action::ExitQuietThen(_) => "Turning off Quiet mode and applying wallpaper…",
            Action::Retry => "Retrying…",
            Action::CancelMicrophone => "Cancelling microphone request…",
            Action::ConfirmMicrophone(_) => "Microphone capture requested. Waiting for renderer…",
            _ => "Waiting for renderer…",
        };
        let monitor_submission = self.monitor_submission(apply_action);
        let preserved_meter = self.meter_renderer.filter(|_| {
            self.audio_output
                .as_deref()
                .is_some_and(|owner| Controller::keeps_monitor_meter(&action, owner))
                && matches!(
                    self.saved_wallpaper,
                    Some(papertoy_profile_store::WallpaperProfile::Independent { .. })
                )
        });
        // A sample already in flight must not repaint a superseded session.
        if preserved_meter.is_none() && !is_screensaver {
            self.live_meter.set(None);
        }
        if worker.try_send(Job(id, action, self.quiet_epoch)).is_err() {
            let message = "Worker unavailable. Restart Settings.".into();
            if screensaver_toggle {
                self.screensaver_toggle_status(message);
            } else if is_screensaver {
                self.screensaver_status(message);
            } else {
                self.status(message);
            }
            self.sync_meter_demand();
            return;
        }
        if is_shader_apply {
            self.preference_draft
                .submitted
                .insert(id, self.preference_draft.current);
        }
        if pausing {
            self.suspend_native_preview_for_pause();
        }
        if let Some(submission) = monitor_submission {
            self.monitor_submissions.insert(id, submission);
        }
        if is_screensaver {
            self.screensaver_pending = true;
            if screensaver_toggle {
                self.screensaver_toggle_status("Saving screensaver state…".into());
            } else {
                self.screensaver_status("Saving screensaver…".into());
            }
            self.refresh_tray();
            self.sync_meter_demand();
        } else {
            self.microphone_prompt = None;
            if starting_quiet {
                self.quiet_starting = true;
                self.suspend_previews();
            }
            self.generation = id;
            self.pending_meter = preserved_meter.map(|renderer| (id, renderer));
            self.set_status(pending, message.into());
        }
    }
    fn suspend_native_preview_for_pause(&mut self) {
        self.native_preview_pausing = true;
        if self.workspace.is_native() {
            self.reset_preview();
        }
    }
    pub fn report(&mut self, r: Report) {
        let mut r = r;
        let completion = r.control_completion.take();
        self.apply_report(r);
        if !self.playback_switch_disabled() {
            self.sync_performance(false);
        }
        if let Some((reply, result)) = completion {
            let _ = reply.try_send(result);
        }
    }

    fn apply_report(&mut self, r: Report) {
        if r.clock_only {
            if r.id == self.generation
                && r.quiet_epoch == self.quiet_epoch
                && !self.quiet.blocks_playback()
                && self.playback == Playback::Running
            {
                self.clock_status = r.clock_status;
            }
            return;
        }
        if r.manual_screensaver {
            if !r.text.is_empty() {
                eprintln!("Papertoy: {}", r.text);
            }
            self.manual_screensaver_notice = r.text;
            return;
        }
        if let Some(state) = r.screensaver_enabled {
            self.screensaver_enabled = state;
            if r.screensaver {
                self.screensaver_pending = false;
                self.screensaver_toggle_status(r.text);
            } else if !self.screensaver_pending {
                self.screensaver_toggle_notice.clear();
            }
            self.refresh_tray();
            self.sync_meter_demand();
            return;
        }
        if r.screensaver {
            if std::mem::take(&mut self.screensaver_pending) {
                self.screensaver_status(r.text);
                self.refresh_tray();
            }
            self.sync_meter_demand();
            return;
        }
        if !r.quiet_event && r.id != self.generation {
            return;
        }
        if !r.quiet_event && !r.save_progress && self.drop_live_job == Some(r.id) {
            self.drop_live_job = None;
            self.drop_live_notice.clone_from(&r.text);
        }
        let quiet_changed = self.quiet_epoch != r.quiet_epoch;
        if quiet_changed {
            self.community.cancel_apply();
            self.common_import.cancel_apply();
            self.shadertoy.pause_validation();
            self.manual_screensaver_notice.clear();
        }
        self.retry = r.retry;
        if !r.save_progress && !r.quiet_event {
            self.native_preview_pausing = false;
        }
        self.playback = r.playback;
        let entering_independent = matches!(
            r.wallpaper_profile,
            Some(papertoy_profile_store::WallpaperProfile::Independent { .. })
        ) && !matches!(
            self.saved_wallpaper,
            Some(papertoy_profile_store::WallpaperProfile::Independent { .. })
        );
        self.saved_wallpaper = r.wallpaper_profile.clone();
        self.wallpaper_v3 = r.wallpaper_v3;
        let previous_playlist = self.playlist();
        self.playlist_launcher = r.playlist;
        if quiet_changed || previous_playlist != self.playlist() {
            self.set_playlist_deadline(None);
        }
        if self.wallpaper_v3 && !self.per_monitor {
            // A peer can migrate the record while Settings is still editing
            // a legacy target. Shared v3 never submits a literal connector.
            self.output = Some(DisplayTarget::All);
            self.pipes.output = DisplayTarget::All;
            self.drop_draft.output = DisplayTarget::All;
            self.paperx_draft.output = DisplayTarget::All;
        }
        self.running_outputs = r.running_outputs;
        self.audio_output = r.audio_output;
        self.has_saved_wallpaper = r.has_saved_wallpaper;
        self.running_audio = r.running_audio;
        self.meter_renderer = r.meter_renderer;
        self.clock_status = r.clock_status;
        if quiet_changed
            || self
                .pending_meter
                .is_some_and(|(_, renderer)| Some(renderer) != self.meter_renderer)
        {
            self.pending_meter = None;
        }
        self.save_stop = r.save_stop;
        self.microphone_prompt = r.microphone_prompt;
        self.quiet = r.quiet;
        self.quiet_epoch = r.quiet_epoch;
        if self.quiet.blocks_playback() || quiet_changed {
            self.preview_needs_choice = true;
            self.suspend_previews();
        }
        // This is the current saved engine, not an acknowledgement of the
        // current draft. Even a later Pause report must clear a stale snapshot.
        if !self.per_monitor
            && (r.saved_pipes
                || r.saved_drop
                || r.wallpaper_profile
                    .as_ref()
                    .and_then(|p| p.single())
                    .is_some_and(|p| matches!(p.engine, Engine::PaperX { .. })))
        {
            if let Some(path) = self.confirmed_shader.take() {
                self.draft.get_or_insert(path);
                if self.workspace == Workspace::Local {
                    self.reset_preview();
                }
            }
            self.confirmed_bundle = None;
            self.shared_shader_snapshot = None;
        }
        if r.save_progress {
            self.set_status(StatusKind::Pending, r.text);
            return;
        }
        if r.quiet_event {
            // A profile notification can arrive while a UI request is queued.
            // Update the gates immediately without claiming that request finished
            // or changing the user's draft/editor state.
            self.preference_draft.submitted.retain(|id, _| *id > r.id);
            if self.status_kind.pending() {
                self.sync_meter_demand();
                self.refresh_tray();
            } else {
                self.status(r.text);
            }
            return;
        }
        let kind = if self.status_kind == StatusKind::PlaybackPending
            && self.playback_focused
            && r.playback != Playback::Idle
        {
            StatusKind::PlaybackResult
        } else {
            StatusKind::Notice
        };
        self.quiet_starting = false;
        if let Some(submission) = r
            .confirmed_apply
            .and_then(|id| self.monitor_submissions.remove(&id))
        {
            self.acknowledge_monitor(submission);
        }
        self.monitor_submissions
            .retain(|id, _| Some(*id) == r.waiting_apply);
        // Retry may finish a previously parked Apply. Acknowledge the edits
        // it actually saved, not any typing that happened while it waited.
        if let Some(edits) = r
            .confirmed_apply
            .and_then(|id| self.preference_draft.submitted.remove(&id))
        {
            self.preference_draft.confirmed = edits;
        }
        self.preference_draft
            .submitted
            .retain(|id, _| Some(*id) == r.waiting_apply);
        if entering_independent && !self.per_monitor {
            if let Some(papertoy_profile_store::WallpaperProfile::Independent {
                overrides, ..
            }) = &self.saved_wallpaper
            {
                self.override_drafts = overrides
                    .iter()
                    .map(|(key, render)| (key.clone(), (*render).into()))
                    .collect();
            }
            let output = self
                .outputs
                .iter()
                .find(|output| self.monitor_profile(output).is_some())
                .cloned()
                .or_else(|| {
                    let papertoy_profile_store::WallpaperProfile::Independent {
                        assignments, ..
                    } = self.saved_wallpaper.as_ref()?
                    else {
                        return None;
                    };
                    assignments.keys().next().cloned()
                });
            if let Some(output) = output {
                let was_pending = self.status_kind;
                self.status_kind = StatusKind::Notice;
                self.edit_monitor(output);
                self.status_kind = was_pending;
            }
        }
        if let Some(brightness) = r.restored_brightness
            && !self.preference_edited(Preference::Brightness)
        {
            self.brightness = BrightnessDraft(rune::TextEdit::new(brightness.to_string()));
        }
        if let Some(profile) = r.restored_pipes
            && self.pipes_renderer.is_some()
            && !self.pipes.touched
            && !self.draft_explicit
            && self.workspace == Workspace::Local
            && let Some(draft) = PipesDraft::from_profile(&profile)
        {
            self.pipes = draft;
            self.workspace = Workspace::Pipes;
            self.reset_preview();
        }
        if let Some(profile) = r.restored_drop
            && self.drop_renderer.is_some()
            && !self.drop_draft.touched
            && !self.draft_explicit
            && (matches!(self.workspace, Workspace::Local | Workspace::Drop)
                || (self.workspace == Workspace::Pipes && !self.pipes.touched))
            && let Some(draft) = DropDraft::from_profile(profile)
        {
            self.drop_draft = draft;
            self.workspace = Workspace::Drop;
            self.reset_preview();
        }
        if let Some(profile) = r.restored_paperx
            && !self.per_monitor
            && !self.paperx_draft.touched
            && !self.draft_explicit
            && self.workspace == Workspace::Local
            && let Engine::PaperX { settings } = profile.engine
        {
            self.paperx_draft = xscreen::Draft::new(settings, profile.selected_output);
            self.workspace = Workspace::PaperX;
            self.reset_preview();
        }
        if let Some((target, prefs, audio, recipe, controls, overrides, shader)) = r.restored {
            if !self.preference_edited(Preference::Target) {
                self.output = Some(target);
            }
            if self.render_preferences.wallpaper().is_none()
                && !self.preference_edited(Preference::Render)
            {
                self.display_draft = prefs.into();
            }
            if !self.preference_edited(Preference::Overrides) {
                self.editing_overrides = false;
                self.editing_name = None;
                self.override_drafts = overrides.into_iter().map(|(n, p)| (n, p.into())).collect();
            }
            if self.audio_preferences.global().is_none()
                && !self.preference_edited(Preference::Audio)
            {
                self.load_audio(crate::audio_preferences::Global {
                    audio,
                    recipe,
                    controls,
                    beat_clock: r.restored_beat_clock.unwrap_or_default(),
                    audio_app: self
                        .saved_wallpaper
                        .as_ref()
                        .and_then(|p| p.single())
                        .and_then(|p| p.engine.audio_app())
                        .map(str::to_owned),
                });
            }
            if !self.draft_explicit {
                self.reset_preview();
                self.draft = None;
                self.shared_shader_snapshot = self
                    .saved_wallpaper
                    .as_ref()
                    .and_then(|wallpaper| SharedShader::from_single(wallpaper, &shader));
                self.confirmed_shader = Some(shader);
                self.confirmed_bundle = r.restored_bundle;
                self.confirmed_output = None;
            }
        }
        self.sync_editor(false);
        self.sync_live_preview();
        self.set_status(kind, r.text);
        self.pending_meter = None;
        if self.invalidated_prompt.take() == Some(r.id) && self.microphone_prompt.is_some() {
            self.invalidate_microphone_prompt();
        }
    }
    fn screensaver_status(&mut self, message: String) {
        eprintln!("Papertoy: {message}");
        self.screensaver_notice = message;
    }
    fn screensaver_toggle_status(&mut self, message: String) {
        if !message.is_empty() {
            eprintln!("Papertoy: {message}");
        }
        self.screensaver_toggle_notice = message;
    }
    pub(super) fn use_as_screensaver(&mut self) {
        if self.screensaver_pending {
            return;
        }
        if self.editor.open && self.editor.dirty() {
            self.screensaver_status(
                "Save your edits (and select the file if you saved a copy), or discard your edits before setting the screensaver."
                    .into(),
            );
            return;
        }
        if self.status_kind.pending() {
            self.screensaver_status(
                "Wait for the wallpaper request to finish, then try again.".into(),
            );
            return;
        }
        if let Some(path) = self.available().cloned() {
            self.send(Action::UseAsScreensaver(path));
        }
    }
    pub(super) fn apply(&mut self, _: &mut Tx) {
        if self.page != Page::Wallpaper || self.folders.open || self.apply_intent().is_none() {
            return;
        }
        if self.workspace == Workspace::PaperX {
            if self.paperx_renderer.is_some() {
                match self.paperx_draft.profile() {
                    Ok(profile) => self.send_wallpaper(Action::ApplyPaperX(profile)),
                    Err(message) => self.status(message.into()),
                }
            }
        } else if self.workspace == Workspace::Drop {
            match self.drop_draft.profile() {
                Ok(profile) => self.send_wallpaper(Action::ApplyDrop(profile)),
                Err(message) => self.status(message),
            }
        } else if self.workspace == Workspace::Pipes {
            match self.pipes.profile() {
                Ok(profile) => self.send_wallpaper(Action::ApplyPipes(profile)),
                Err(message) => self.status(message.into()),
            }
        } else {
            self.apply_draft(None);
        }
    }
    fn local_apply_ready(&self) -> bool {
        (self.available().is_some() || self.confirmed_shader.is_some())
            && self.output.as_ref().is_some_and(|output| match output {
                DisplayTarget::All => true,
                DisplayTarget::Named(name) => crate::wire::valid_output(name),
            })
            && !(self.editor.open && self.editor.dirty())
            && self.brightness.percent().is_ok()
            && self.display_draft.preferences().is_ok()
            && self
                .override_drafts
                .values()
                .all(|draft| draft.preferences().is_ok())
            && self.render_preferences.error().is_none()
            && (!self.supports_wallpaper_audio
                || self
                    .preview_draft(self.selected().map(PathBuf::as_path))
                    .is_ok())
    }

    fn wallpaper_apply_enabled(&self) -> bool {
        self.page == Page::Wallpaper
            && !self.folders.open
            && self.microphone_prompt.is_none()
            && !self.apply_pending()
            && self.apply_intent().is_some()
            && match self.workspace {
                Workspace::Local => self.local_apply_ready(),
                Workspace::Pipes => self.pipes.profile().is_ok(),
                Workspace::Drop => self.drop_draft.profile().is_ok(),
                Workspace::PaperX => {
                    self.paperx_renderer.is_some() && self.paperx_draft.profile().is_ok()
                }
                _ => false,
            }
    }
    pub(super) fn effective_render(
        &self,
        defaults: RenderPreferences,
        connector: Option<RenderPreferences>,
    ) -> RenderPreferences {
        let recommendation = self
            .selected()
            .map(|p| self.render_preferences.recommendation(p))
            .unwrap_or_default();
        let global = self.render_policy.resolve(defaults, recommendation);
        connector.map_or(global, |p| crate::render_preferences::layer(global, p))
    }

    pub(crate) fn apply_draft(&mut self, imported: Option<(PathBuf, blake3::Hash)>) {
        // Bootstrap must observe the saved revision before any draft is submitted.
        if self.apply_pending() || self.microphone_prompt.is_some() || self.apply_intent().is_none()
        {
            return;
        }
        if self.editor.open && self.editor.dirty() {
            self.status("Save your edits (and select the file if you saved a copy), or discard your edits before applying.".into());
            return;
        }
        let shader = if let Some((path, digest)) = imported {
            Some(ShaderSource::Imported(path, digest))
        } else if self.confirmed_shader.is_some() && self.shared_snapshot_required() {
            let Some(snapshot) = self.saved_shared_snapshot().cloned() else {
                self.confirmed_shader = None;
                self.confirmed_bundle = None;
                self.confirmed_output = None;
                self.editor = Default::default();
                self.preserve_empty_draft = true;
                self.reset_preview();
                self.sync_live_preview();
                self.status(SharedShader::MISSING.into());
                return;
            };
            Some(ShaderSource::SharedSnapshot(snapshot))
        } else if self.confirmed_shader.is_some() {
            Some(
                self.confirmed_output
                    .clone()
                    .map_or(ShaderSource::Confirmed, ShaderSource::ConfirmedOn),
            )
        } else {
            self.available().cloned().map(ShaderSource::Library)
        };
        let Some(shader) = shader else {
            return;
        };
        let Some(output) = self.output.clone() else {
            self.status("Choose All Displays or a named display.".into());
            return;
        };
        let mut overrides = papertoy_profile_store::OutputOverrides::new();
        let brightness = match self.brightness.percent() {
            Ok(value) => value,
            Err(message) => {
                self.status(message.into());
                return;
            }
        };
        for (name, draft) in &self.override_drafts {
            match draft.preferences() {
                Ok(p) if p != Default::default() => {
                    overrides.insert(name.clone(), p);
                }
                Ok(_) => (),
                Err(why) => {
                    self.status(format!("Override for {name}: {why}"));
                    return;
                }
            }
        }
        let defaults = match self.display_draft.preferences() {
            Ok(p) => p,
            Err(why) => {
                self.status(why.into());
                return;
            }
        };
        if let Some(error) = self.render_preferences.error() {
            self.status(error.to_owned());
            return;
        }
        let policy = self.render_policy;
        // All Displays forwards the sparse overrides to the renderer. A
        // single connector gets the same precedence through its startup args.
        let connector = match &output {
            DisplayTarget::Named(name) if !self.per_monitor => overrides.get(name).copied(),
            _ => None,
        };
        let effective = self.effective_render(defaults, connector);
        // Save the raw defaults separately from the resolved Apply snapshot.
        let (audio, recipe, controls, beat_clock, audio_app) = if self.supports_wallpaper_audio {
            match if self.per_monitor {
                self.monitor_audio_for_apply(self.selected().map(PathBuf::as_path))
            } else {
                self.save_audio_for_apply()
            } {
                Ok(value) => value,
                Err(error) => {
                    self.status(error);
                    return;
                }
            }
        } else {
            (
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                None,
            )
        };
        let wallpaper = Wallpaper { policy, defaults };
        let saved = self.render_preferences.wallpaper();
        if !self.per_monitor
            && (saved.is_some() || policy != Policy::default() || effective != defaults)
            && saved != Some(wallpaper)
            && let Err(error) = self.render_preferences.save_wallpaper(wallpaper)
        {
            self.status(error);
            return;
        }
        self.send_wallpaper(Action::Apply(
            shader, output, effective, audio, recipe, controls, beat_clock, overrides, audio_app,
            brightness,
        ));
    }
    pub fn ready(&mut self) {
        self.window_open = true;
        self.sync_emblem();
        self.sync_editor(false);
        self.sync_live_preview();
        self.catalog_command(Command::Open);
        // Rune calls this again when a hidden window reopens. Startup loads
        // the draft once in App::init; reopening never starts playback.
        crate::displays::discover(&rune::displays()).install(self);
        if self.output.is_none() {
            self.output = self.outputs.first().cloned().map(DisplayTarget::Named);
        }
    }
}
fn button(
    k: &Kit,
    label: &'static str,
    skin: ButtonVariant,
    act: fn(&mut Settings, &mut Tx),
) -> El {
    Button::new(label)
        .variant(skin)
        .control_size(ControlSize::Large)
        .on_press_tx(act)
        .build(k)
        .key(label)
        .press_on_return()
}
fn window_actions(k: &Kit) -> El {
    row()
        .gap(space::S2)
        .flex_wrap()
        .child(button(
            k,
            "Hide settings",
            ButtonVariant::GhostMuted,
            |_, tx| tx.close_window(),
        ))
        .child(button(
            k,
            "Quit Papertoy Desktop",
            ButtonVariant::GhostMuted,
            crate::editor::request_quit,
        ))
}
fn audio_controls(s: &Settings, k: &Kit) -> El {
    let mut modes = row().flex_wrap().gap(space::S2);
    for (label, mode) in crate::audio_preferences::MODES {
        modes = modes.child(
            crate::displays::choice(k, label, s.audio == mode, move |s| s.set_audio_mode(mode))
                .key(format!("audio-choice:{label}")),
        );
    }
    // Keep the mode buttons under the same parent when recipes appear. Moving
    // a focused toggle into a new subtree makes keyboard focus skip the recipes.
    let controls = col().gap(space::S3).child(section_card(k, "Audio Source")
        .child(modes)
        .children((s.audio == AudioMode::SystemPlayback).then(|| crate::audio_app::picker(
            s, k, "wallpaper-audio-app", &s.audio_draft.audio_app,
            |s| &mut s.audio_draft.audio_app, |s| s.mark_audio_edit(AudioEdit::Mode),
        )))
        .children(s.meter_available().then(|| meter_controls(s, k, Page::Wallpaper)))
        .child(caption(k, "System playback listens to desktop audio. Microphone needs confirmation each time wallpaper starts."))
        .child(crate::audio_editor::beat_clock_row(
            k,
            &s.beat_clock,
            "papertoy",
            Settings::toggle_beat_clock,
            |s| &mut s.beat_clock.port,
            |s, _| {
                s.mark_audio_edit(AudioEdit::Effects);
            },
        ))
        .children(s.clock_status.iter().map(|(target, port, status)| {
            caption(k, &clock_caption(target, *port, *status)).key(format!("clock-status:{}", target.label()))
        })));
    if s.audio == AudioMode::Off && !s.beat_clock.enabled {
        return controls;
    }
    let mut recipes = row().flex_wrap().gap(space::S2);
    for (label, recipe) in crate::audio_preferences::RECIPES {
        recipes = recipes.child(
            crate::displays::choice(k, label, s.recipe == recipe, move |s| {
                if s.recipe != recipe {
                    s.mark_audio_edit(AudioEdit::Effects);
                    s.recipe = recipe;
                    if let Some(strength) = recipe.new_recipe_strength() {
                        s.audio_draft.set_recipe_strength(strength);
                    }
                    s.refresh_test_beat();
                }
            })
            .key(format!("recipe-choice:{label}")),
        );
    }
    controls
        .child(
            section_card(k, "Beat Filter")
                .child(caption(k, "Playback effect"))
                .child(recipes)
                .children(crate::audio_editor::global_effect(s, k)),
        )
        .child(
            section_card(k, "Shader Modulation")
                .child(crate::audio_editor::global_modulation(s, k)),
        )
}

fn clock_caption(target: &DisplayTarget, port: u16, status: crate::wire::ClockState) -> String {
    use crate::wire::ClockState::*;
    let text = match status {
        Unavailable => "Status unavailable with this PaperToy version".into(),
        Delayed => "Beat clock status temporarily unavailable".into(),
        Waiting => "Waiting for beat clock".into(),
        Expired => "Beat clock expired; waiting for signal".into(),
        Locked { bpm_centi, playing } => format!(
            "Beat clock locked at {}.{:02} BPM{}",
            bpm_centi / 100,
            bpm_centi % 100,
            if playing { "" } else { " (transport paused)" }
        ),
    };
    format!("{} · UDP {port} · {text}", target.label())
}

impl Settings {
    fn meter_available(&self) -> bool {
        self.meter_renderer.is_some()
            && self.playback == Playback::Running
            && self.running_audio == Some(AudioMode::SystemPlayback)
            && !self.quiet.blocks_playback()
            && !self.quiet_starting
    }

    pub fn set_meter_window_visible(&mut self, visible: bool) {
        self.meter_window_visible = visible;
        self.sync_meter_demand();
    }

    fn sync_meter_demand(&mut self) {
        if !self.meter_panel_mounted() {
            self.meter_panel_visible = false;
        }
        // Rune can retain the last viewport observation across a hide, or
        // report a new one before ready. Require both window and panel gates.
        self.live_meter.set(
            if self.window_open
                && self.meter_panel_visible
                && self.meter_window_visible
                && (!self.pending()
                    || self.pending_meter.is_some_and(|(id, renderer)| {
                        id == self.generation && Some(renderer) == self.meter_renderer
                    }))
            {
                self.meter_renderer
            } else {
                None
            },
        );
    }

    fn meter_panel_mounted(&self) -> bool {
        self.live_meter_opt_in
            && self.meter_available()
            && !self.folders.open
            && match self.page {
                Page::Wallpaper => self.workspace == Workspace::Local && self.folds.audio,
                Page::AppSettings => false,
                Page::Experimental => true,
            }
    }

    fn observe_meter(&mut self, page: Page, tx: &mut Tx) {
        if self.page != page {
            return;
        }
        // Rune's on_visible only intersects the window, not the scroll pane.
        // The footer can cover bars that are still inside the window bounds.
        let [x, y, w, h] = self.meter_geometry.bars.get();
        let [left, top, width, height] = self.meter_geometry.viewport.get();
        let visible_w = (x + w).min(left + width) - x.max(left);
        let visible_h = (y + h).min(top + height) - y.max(top);
        self.meter_panel_visible = w > 0. && h > 0. && visible_w >= w / 2. && visible_h >= h / 2.;
        self.sync_meter_demand();
        tx.live_only();
    }

    fn set_audio_mode(&mut self, mode: AudioMode) {
        if self.audio == mode {
            return;
        }
        self.mark_audio_edit(AudioEdit::Mode);
        let previous_recipe = self.recipe;
        if mode == AudioMode::Off && !self.beat_clock.enabled {
            self.recipe = AudioRecipe::ShaderOnly;
        } else if self.audio == AudioMode::Off
            && self.recipe == AudioRecipe::ShaderOnly
            && !self.audio_draft.has_global_response()
        {
            self.recipe = AudioRecipe::PulseZoom;
        }
        self.audio = mode;
        if mode != AudioMode::SystemPlayback {
            self.audio_draft.audio_app = Default::default();
        }
        if self.recipe != previous_recipe {
            self.audio_edits[AudioEdit::Effects as usize] = self.next_draft_generation();
        }
        self.refresh_test_beat();
    }

    pub(crate) fn toggle_beat_clock(&mut self) {
        self.mark_audio_edit(AudioEdit::Effects);
        self.beat_clock.enabled = !self.beat_clock.enabled;
        if !self.beat_clock.enabled && self.audio == AudioMode::Off {
            self.recipe = AudioRecipe::ShaderOnly;
        }
        self.refresh_test_beat();
    }
}

fn shell(s: &Settings, k: &Kit, gutter: f32, width: f32, height: f32) -> El {
    // Give scroll panes an explicit viewport in zoomed points. Measuring a
    // percentage-height root against its children can let the footer escape
    // the viewport when system text size changes.
    let window = col().key("settings").size(width, height).fill(k.c.page);
    let toolbar = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(space::S2)
        .flex_wrap()
        .px(gutter)
        .py(space::S2)
        .fill(k.c.bg_base)
        .border_sides([0., 0., 1., 0.], k.c.border_muted)
        .child(
            row()
                .items_center()
                .gap(space::S2)
                .children(
                    s.emblem_pixels
                        .as_ref()
                        .filter(|_| width >= COMPACT_WIDTH)
                        .map(|emblem| {
                            rune::el()
                                .size(40., 40.)
                                .pixels(emblem)
                                .key("runepaper-emblem")
                        }),
                )
                .child(text("RunePaper").font(type_::TITLE).color(k.c.text_base)),
        );
    let mut tabs = row()
        .gap(space::S1)
        .flex_wrap()
        .role("group")
        .label("Workspace");
    for (label, page) in [
        ("Wallpaper", Page::Wallpaper),
        ("App Settings", Page::AppSettings),
        ("Experimental", Page::Experimental),
    ] {
        tabs = tabs.child(
            crate::displays::choice(k, label, s.page == page, move |s| s.switch_page(page))
                .key(format!("page:{label}")),
        );
    }
    let mut actions = row()
        .min_w(0.)
        .gap(space::S2)
        .flex_wrap()
        .key("wallpaper-toolbar");
    if let Some(label) = match s.playback {
        Playback::Running if s.live_microphone().is_some() => {
            Some("Stop microphone & pause wallpaper")
        }
        Playback::Running => Some("Pause wallpaper"),
        Playback::Paused if s.quiet == Quiet::On => Some("Resume (exit Quiet)"),
        Playback::Paused => Some("Resume wallpaper"),
        Playback::Idle => None,
    } {
        // One shared control stays mounted and focused while the worker replies.
        // Bind the intent that was actually presented, not the Quiet state
        // at callback time: a stale ordinary Resume must never exit Quiet.
        let (playback, quiet, epoch) = (s.playback, s.quiet, s.quiet_epoch);
        let control = Button::new(label)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Large)
            .on_press_tx(move |s: &mut Settings, _| match (playback, quiet) {
                (Playback::Running, _) => s.send(Action::Pause),
                (Playback::Paused, Quiet::On) if s.quiet_epoch == epoch => {
                    s.send(Action::ResumeFromQuiet);
                }
                (Playback::Paused, Quiet::On) => (),
                _ => s.send(Action::Resume),
            })
            .build(k)
            .press_on_return()
            .key("playback")
            .disabled(
                s.playback == Playback::Paused
                    && (s.quiet == Quiet::Unavailable
                        || (s.quiet == Quiet::On && !s.can_resume_from_quiet())),
            )
            .on_focus_change(|s: &mut Settings, focused, _| {
                s.playback_focused = focused;
                if !focused && s.status_kind == StatusKind::PlaybackResult {
                    s.status_kind = StatusKind::Notice;
                }
            });
        actions = actions.child(if let Some(mode) = s.live_microphone() {
            control.label(format!(
                "{} capture requested. {label}",
                crate::audio_preferences::label(mode)
            ))
        } else if s.status_kind.describes_playback() {
            // Keep the action and result in one utterance for screen readers.
            control
                .busy(s.status_kind.pending())
                .label(format!("{label}. {}", s.status))
        } else {
            control
        });
    }
    // Never offer to apply a hidden Local draft.
    if s.page == Page::Wallpaper
        && s.microphone_prompt.is_none()
        && !s.folders.open
        && matches!(
            s.workspace,
            Workspace::Local | Workspace::Pipes | Workspace::Drop | Workspace::PaperX
        )
    {
        let intent = s.apply_intent();
        let suffix = if s.quiet == Quiet::On {
            " (exit Quiet)"
        } else {
            ""
        };
        actions = actions.child(
            Button::new(&if s.per_monitor {
                format!(
                    "Apply to {}{suffix}",
                    s.output.as_ref().map_or("monitor", DisplayTarget::label)
                )
            } else if s.quiet == Quiet::On {
                "Apply (exit Quiet)".into()
            } else {
                "Apply wallpaper".into()
            })
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Large)
            .disabled(!s.wallpaper_apply_enabled())
            .on_press_tx(move |s: &mut Settings, tx| {
                if intent.is_some() && s.apply_intent() == intent {
                    s.apply(tx);
                }
            })
            .build(k)
            .key("Apply wallpaper")
            .press_on_return(),
        );
    }
    window.child(
        toolbar
            .child(tabs)
            .child(actions.children(header_update(s, k))),
    )
}

fn header_update(s: &Settings, k: &Kit) -> Option<El> {
    s.updater.as_ref()?;
    let (text, label, variant, busy, action): (_, String, _, _, fn(&mut Settings, &mut Tx)) =
        match &s.update_state {
            UpdateState::Available(summary) => (
                "↓ Update",
                available_update(summary),
                ButtonVariant::Contrast,
                false,
                Settings::install_update,
            ),
            UpdateState::Updating => (
                "↓ Updating…",
                "Installing update…".into(),
                ButtonVariant::Neutral,
                true,
                Settings::install_update,
            ),
            UpdateState::RestartReady(_) => (
                "↻ Restart",
                "Restart RunePaper to apply update".into(),
                ButtonVariant::Contrast,
                false,
                Settings::restart_for_update,
            ),
            UpdateState::Restarting => (
                "↻ Restarting…",
                "Restarting RunePaper…".into(),
                ButtonVariant::Neutral,
                true,
                Settings::restart_for_update,
            ),
            _ => return None,
        };
    Some(
        Button::new(text)
            .variant(variant)
            .control_size(ControlSize::Small)
            .disabled(busy)
            .on_press_tx(action)
            .build(k)
            .key("header-update")
            .label(label)
            .busy(busy)
            .press_on_return(),
    )
}

const COMPACT_WIDTH: f32 = 520.;
const LIBRARY_SPLIT_WIDTH: f32 = 680.;
fn library_confirmed_notice(s: &Settings) -> Option<String> {
    let path = s.confirmed_shader.as_deref()?;
    Some(format!(
        "Apply keeps the saved version of {}. Select the shader again in Library to use the current file instead.",
        name(path)
    ))
}

pub(super) fn shortcut(s: &mut Settings, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    if tx.key_repeat() || tx.focus_within("shader-source") {
        return false;
    }
    let wallpaper = s.page == Page::Wallpaper && !s.folders.open;
    let search = wallpaper
        .then_some(match s.workspace {
            Workspace::Local => Some("library-search"),
            Workspace::Community => Some("community-search"),
            Workspace::PaperX if matches!(s.paperx_catalog, Some(Ok(_))) => Some("paperx-search"),
            _ => None,
        })
        .flatten();

    if event.key == Key::Escape && event.mods == rune::Mods::default() {
        // Escape is a deliberate clear action only in the active search;
        // every other text field (and Rune's IME) keeps its own Escape.
        if tx.text_focused() && !search.is_some_and(|key| tx.focus_within(key)) {
            return false;
        }
        if s.folders.open {
            crate::folders::close(s, tx);
            return true;
        }
        return match search {
            Some("library-search") if !s.library_search.text.is_empty() => {
                clear_local_search(s, tx);
                true
            }
            Some("community-search") => crate::community::clear_search(s, tx),
            Some("paperx-search") => xscreen::clear_search(s, tx),
            _ => false,
        };
    }
    let m = event.mods;
    if tx.text_focused()
        || !m.ctrl
        || m.alt
        || m.shift
        || m.logo
        || tx.key_modifier_state().alt_graph()
        || tx.key_modifier_state().hyper()
        || tx.key_modifier_state().xkb_meta()
    {
        return false;
    }
    match event.key {
        Key::Enter if s.wallpaper_apply_enabled() => s.apply(tx),
        Key::Enter
            if wallpaper
                && s.workspace == Workspace::Community
                && crate::community::apply_enabled(s) =>
        {
            crate::community::apply(s)
        }
        Key::Enter
            if wallpaper
                && s.workspace == Workspace::Shadertoy
                && crate::shadertoy::apply_enabled(s) =>
        {
            crate::shadertoy::save(s, true)
        }
        Key::Enter
            if wallpaper
                && s.workspace == Workspace::Import
                && crate::common_import::apply_enabled(s) =>
        {
            crate::common_import::apply(s)
        }
        Key::Command('p')
            if s.playback == Playback::Running
                && (!s.playback_switch_disabled() || s.save_stop.is_some()) =>
        {
            s.send(Action::Pause)
        }
        Key::Command('p') if s.playback == Playback::Paused && !s.playback_switch_disabled() => {
            match s.quiet {
                Quiet::Off => s.send(Action::Resume),
                Quiet::On if s.can_resume_from_quiet() => s.send(Action::ResumeFromQuiet),
                _ => return false,
            }
        }
        Key::Command('f') if search.is_some() => tx.focus(search.unwrap(), true),
        Key::Command('r') if wallpaper => match s.workspace {
            Workspace::Local if local_shuffle_enabled(s) => shuffle_local(s, tx),
            Workspace::Community if crate::community::shuffle_enabled(s) => {
                crate::community::shuffle(s, tx)
            }
            Workspace::Drop if s.drop_draft.is_mashup() => milkdrop::new_mashup(s),
            _ => return false,
        },
        _ => return false,
    }
    true
}

fn playlist_card(s: &Settings, k: &Kit) -> El {
    const INTERVALS: [u32; 4] = [5, 15, 30, 60];
    let config = s.playlist();
    banner_surface(k)
        .child(
            Checkbox::new(config.enabled)
                .label("Enable auto-cycle")
                .on_toggle(|s: &mut Settings| s.edit_playlist(|p| p.enabled = !p.enabled))
                .build(k)
                .key("playlist-enabled"),
        )
        .child(caption(k, "Source"))
        .child(
            SegmentedControl::new(
                &["Favorites", "Saved Scenes"],
                Some(usize::from(config.source == PlaylistSource::Scenes)),
            )
            .label("Playlist source")
            .fit()
            .on_pick(|s: &mut Settings, i, _| {
                s.edit_playlist(|p| {
                    p.source = [PlaylistSource::Favorites, PlaylistSource::Scenes][i]
                })
            })
            .build(k)
            .key("playlist-source"),
        )
        .child(caption(
            k,
            &format!("Interval · {} min", config.interval_minutes),
        ))
        .child(
            SegmentedControl::new(
                &["5m", "15m", "30m", "60m"],
                INTERVALS.iter().position(|m| *m == config.interval_minutes),
            )
            .label("Playlist interval")
            .fit()
            .on_pick(|s: &mut Settings, i, _| {
                s.edit_playlist(|p| p.interval_minutes = INTERVALS[i])
            })
            .build(k)
            .key("playlist-interval"),
        )
        .child(caption(
            k,
            "Auto-cycle needs active wallpaper and skips items that use a microphone.",
        ))
        .child(
            row().child(
                Button::new("Next now")
                    .disabled(!s.playlist_next_enabled())
                    .on_press(|s: &mut Settings| {
                        s.playlist_next(false);
                    })
                    .build(k)
                    .key("playlist-next")
                    .press_on_return(),
            ),
        )
        .children(
            (!s.playlist_notice.is_empty())
                .then(|| caption(k, &s.playlist_notice).live_region(LiveRegion::Polite)),
        )
}

fn scenes_bar(s: &Settings, k: &Kit) -> El {
    let count = s.scenes.entries().len();
    let header = Button::new(&format!(
        "{} Scenes · {count}",
        if s.scenes_open { "▾" } else { "▸" }
    ))
    .on_press(|s: &mut Settings| s.scenes_open = !s.scenes_open)
    .build(k)
    .key("scenes-toggle")
    .label("Scenes")
    .description(format!("{count} saved scenes"))
    .expanded(s.scenes_open)
    .press_on_return();
    let bar = col()
        .key("scenes-bar")
        .w_full()
        .gap(space::S1)
        .child(
            row().flex_wrap().gap(space::S1).child(header).child(
                Button::new("Auto-Cycle Playlist")
                    .on_press(|s: &mut Settings| s.playlist_open = !s.playlist_open)
                    .build(k)
                    .key("playlist-toggle")
                    .expanded(s.playlist_open)
                    .press_on_return(),
            ),
        )
        .children(s.playlist_open.then(|| playlist_card(s, k)));
    if !s.scenes_open {
        return bar;
    }
    let mut list = col().w_full().gap(space::S1);
    let intent = s.apply_intent();
    for (key, scene) in s.scenes.entries() {
        let load = key.clone();
        let delete = key.clone();
        let id = blake3::hash(key.as_bytes()).to_hex();
        let load = Button::new(if s.quiet == Quiet::On {
            "Load & Apply (exit Quiet)"
        } else {
            "Load & Apply"
        })
        .disabled(!s.scene_apply_enabled())
        .on_press(move |s: &mut Settings| {
            if s.apply_intent() == intent {
                s.apply_scene(&load);
            }
        })
        .build(k)
        .key(format!("scene-load:{id}"))
        .press_on_return()
        .label(format!(
            "Load & Apply {}{}",
            scene.name,
            if s.quiet == Quiet::On {
                " (exit Quiet)"
            } else {
                ""
            }
        ));
        let delete = Button::new("×")
            .on_press(move |s: &mut Settings| {
                let result = s.scenes.remove(&delete, |text| {
                    Settings::queue_scene(s.scenes_worker.as_mut(), text)
                });
                s.scenes_saved(result);
            })
            .build(k)
            .key(format!("scene-delete:{id}"))
            .press_on_return()
            .label(format!("Delete scene {}", scene.name));
        list = list.child(
            col()
                .w_full()
                .gap(space::S1)
                .child(text(&scene.name).wrap().font(k.ty.ui).color(k.c.text_base))
                .child(row().flex_wrap().gap(space::S1).child(load).child(delete)),
        );
    }
    bar.child(
        banner_surface(k)
            .child(caption(
                k,
                if s.saved_wallpaper.is_some() {
                    "Save the last confirmed wallpaper setup."
                } else {
                    "Apply wallpaper once to save your first scene."
                },
            ))
            .child(
                col()
                    .w_full()
                    .gap(space::S1)
                    .child(
                        TextInput::new(&s.scene_name)
                            .label("Scene name")
                            .placeholder("Scene name…")
                            .on_edit(|s: &mut Settings| &mut s.scene_name)
                            .build(k)
                            .key("scene-name")
                            .w_full()
                            .min_w(0.),
                    )
                    .child(
                        row().child(
                            Button::new("Save Scene")
                                .disabled(
                                    s.saved_wallpaper.is_none()
                                        || s.scene_name.text.trim().is_empty(),
                                )
                                .on_press(Settings::save_scene)
                                .build(k)
                                .key("save-scene")
                                .press_on_return(),
                        ),
                    ),
            )
            .children(
                (count != 0).then(|| col().max_h(126.).scroll(ScrollSpec::default()).child(list)),
            )
            .children(
                (!s.scenes_notice.is_empty())
                    .then(|| caption(k, &s.scenes_notice).live_region(LiveRegion::Polite)),
            ),
    )
}

pub fn view(s: &Settings, cx: &mut Cx<Settings>) -> El {
    // Rune lays out the entire view in zoomed points, including Kit controls
    // and editable text. Output DPI is already accounted for by the host.
    cx.zoom(cx.system_text_scale());
    let (width, height) = cx.window_size();
    let mounted = width >= COMPACT_WIDTH && s.emblem_pixels.is_some();
    let dark = cx.system_dark();
    let reduced_motion = cx.is_reduced_motion();
    if let Some(emblem) = &s.emblem {
        emblem.set_view_state(mounted, reduced_motion, dark);
    }
    if let Some(tray) = &s.tray {
        tray.set_reduced_motion(reduced_motion);
    }
    let k = crate::appearance::kit(dark, cx.system_reduced_transparency());
    let gutter = if width >= COMPACT_WIDTH {
        space::S6
    } else {
        space::S3
    };
    let mut layer = Vec::new();
    let workspace = if s.folders.open {
        crate::folders::view(s, k, gutter)
    } else if s.page != Page::Wallpaper {
        meter_viewport(col(), s, s.page)
            .key(format!("page-scroll:{:?}", s.page))
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .px(gutter)
                    .py(space::S3)
                    .gap(space::S3)
                    .child(match s.page {
                        Page::AppSettings => app_settings(s, k, &mut layer),
                        Page::Experimental => experimental(s, k, &mut layer),
                        Page::Wallpaper => unreachable!(),
                    }),
            )
    } else if matches!(s.workspace, Workspace::Import | Workspace::LocalGlsl) {
        col().scroll(ScrollSpec::default()).child(
            col()
                .w_full()
                .px(gutter)
                .py(space::S3)
                .gap(space::S2)
                .child(scenes_bar(s, k).max_w(520.))
                .child(if s.workspace == Workspace::Import {
                    crate::common_import::view(s, k)
                } else {
                    crate::glsl_import::view(s, k)
                }),
        )
    } else if !matches!(
        s.workspace,
        Workspace::Local | Workspace::Pipes | Workspace::Drop | Workspace::PaperX
    ) {
        col().scroll(ScrollSpec::default()).child(
            col()
                .w_full()
                .px(gutter)
                .py(space::S3)
                .gap(space::S2)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(space::S2)
                        .child(library_source(s, k))
                        .child(live_preview_toggle(s, k)),
                )
                .child(native_sources(s, k))
                .child(scenes_bar(s, k).max_w(520.))
                .child(if s.workspace == Workspace::Community {
                    crate::community::view(s, k, width >= LIBRARY_SPLIT_WIDTH)
                } else {
                    crate::shadertoy::view(s, k, width >= LIBRARY_SPLIT_WIDTH)
                }),
        )
    } else {
        let wide = width >= LIBRARY_SPLIT_WIDTH;
        let (library, details) = match s.workspace {
            Workspace::Pipes => (pipes_library(s, k), pipes_details(s, k)),
            Workspace::Drop => (milkdrop::library(s, k, &mut layer), milkdrop::details(s, k)),
            Workspace::PaperX => (xscreen::library(s, k), xscreen::details(s, k)),
            _ => (library(s, k, wide), details(s, k, height)),
        };
        if wide {
            row()
                .px(gutter)
                .py(space::S2)
                .gap(space::S3)
                .child(if s.workspace.is_native() {
                    col()
                        .key("native-library-scroll")
                        .w(296.)
                        .min_w(296.)
                        .min_h(0.)
                        .scroll(ScrollSpec::default())
                        .child(library)
                } else {
                    library.w(296.).min_w(296.).h_full().min_h(0.)
                })
                .child(
                    meter_viewport(col(), s, Page::Wallpaper)
                        .key("details-scroll")
                        .grow(1.)
                        .min_w(0.)
                        .min_h(0.)
                        .scroll(ScrollSpec::default())
                        .child(details),
                )
        } else {
            meter_viewport(col(), s, Page::Wallpaper)
                .key("compact-scroll")
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .min_w(0.)
                        .px(gutter)
                        .py(space::S2)
                        .gap(space::S3)
                        .child(library)
                        .child(details),
                )
        }
    };
    let mic = microphone_banner(s, k);
    let editor = crate::editor::banner(s, k);
    let quiet = quiet_banner(s, k);
    let restart = (!s.restart_notice.is_empty()).then(|| {
        banner_surface(k).key("restart-update-notice").child(
            text(&s.restart_notice)
                .wrap()
                .font(k.ty.ui)
                .color(k.c.text_base)
                .live_region(LiveRegion::Polite),
        )
    });
    shell(s, k, gutter, width, height)
        .on_drop_files(Settings::file_dropped)
        .children((!s.file_drop_notice.is_empty()).then(|| {
            caption(k, &s.file_drop_notice)
                .px(gutter)
                .key("file-drop-notice")
                .live_region(LiveRegion::Polite)
        }))
        .children(
            (quiet.is_some() || mic.is_some() || editor.is_some() || restart.is_some()).then(
                || {
                    col()
                        .w_full()
                        .max_h(height * 0.42)
                        .scroll(ScrollSpec::default())
                        .child(
                            col()
                                .key("top-banners")
                                .w_full()
                                .px(gutter)
                                .py(space::S2)
                                .gap(space::S2)
                                .children(quiet)
                                .children(mic)
                                .children(editor)
                                .children(restart),
                        )
                },
            ),
        )
        .child(workspace.w_full().grow(1.).min_h(0.))
        .child(footer(s, k, gutter, width))
        .children(layer)
}

pub(super) fn banner_surface(k: &Kit) -> El {
    col()
        .w_full()
        .padding(space::S3)
        .gap(space::S2)
        .fill(k.c.bg_base)
        .border(1., k.c.border_muted)
        .radius(8.)
}

pub(super) fn section_card(k: &Kit, title: &str) -> El {
    banner_surface(k).child(
        text(title)
            .font(k.ty.body_medium)
            .color(k.c.text_base)
            .role("heading")
            .wrap(),
    )
}

fn caption(k: &Kit, message: &str) -> El {
    text(message).wrap().font(k.ty.ui).color(k.c.text_muted)
}

const QUIET_PAUSED: &str = "Wallpaper playback, audio capture, and automatic previews are paused until you turn Quiet mode off.";
const QUIET_RECOVERY: &str = "Wallpaper playback, audio capture, and automatic previews are blocked. Check that your profile directory and Quiet mode file are private and readable.";

fn quiet_banner(s: &Settings, k: &Kit) -> Option<El> {
    let epoch = s.quiet_epoch;
    let (title, explanation) = match s.quiet {
        Quiet::Off => return None,
        Quiet::On => ("Quiet mode is on", QUIET_PAUSED),
        Quiet::Unavailable => ("Quiet mode status is unavailable", QUIET_RECOVERY),
    };
    Some(
        section_card(k, title)
            .key("quiet-banner")
            .child(caption(k, explanation).live_region(LiveRegion::Polite))
            .children((s.quiet == Quiet::On).then(|| {
                row()
                    .gap(space::S2)
                    .flex_wrap()
                    .child(
                        compact_button(k, "Turn off Quiet mode", |s, _| {
                            if s.quiet == Quiet::On && !s.playback_switch_disabled() {
                                s.send(Action::SetQuiet(false));
                            }
                        })
                        .key("quiet-banner-off")
                        .disabled(s.playback_switch_disabled()),
                    )
                    .children(
                        (s.playback != Playback::Running && s.has_saved_wallpaper).then(|| {
                            compact_button(k, "Turn off Quiet mode & Resume", move |s, _| {
                                if s.quiet_epoch == epoch {
                                    s.send(Action::ResumeFromQuiet);
                                }
                            })
                            .key("quiet-banner-resume")
                            .disabled(!s.can_resume_from_quiet())
                        }),
                    )
            })),
    )
}

fn microphone_banner(s: &Settings, k: &Kit) -> Option<El> {
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    s.microphone_prompt
        .as_ref()
        .map(|(token, mode, wallpaper)| {
            let token = *token;
            banner_surface(k)
                .key("microphone-banner")
                .child(
                    text("Allow microphone capture for this wallpaper?")
                        .font(k.ty.body_medium)
                        .color(k.c.text_base)
                        .wrap()
                        .live_region(LiveRegion::Polite),
                )
                .child(caption(&format!(
                    "{} · {wallpaper}",
                    crate::audio_preferences::label(*mode)
                )))
                .child(caption(
                    "This permission lasts for one start only. Pause to stop capture.",
                ))
                .child(
                    row()
                        .flex_wrap()
                        .gap(space::S2)
                        .child(button(k, "Cancel", ButtonVariant::Neutral, |s, _| {
                            s.send(Action::CancelMicrophone)
                        }))
                        .child(
                            Button::new("Confirm microphone & Apply")
                                .variant(ButtonVariant::Contrast)
                                .on_press_tx(move |s: &mut Settings, _| {
                                    s.send(Action::ConfirmMicrophone(token))
                                })
                                .build(k)
                                .key(format!("confirm-microphone:{token}"))
                                .press_on_return(),
                        ),
                )
        })
}

fn library_source(s: &Settings, k: &Kit) -> El {
    const SOURCES: [Workspace; 3] = [Workspace::Local, Workspace::Community, Workspace::Shadertoy];
    SegmentedControl::new(
        &["Local", "Community", "Shadertoy"],
        SOURCES.iter().position(|&source| source == s.workspace),
    )
    .label("Library source")
    .fit()
    .on_pick(|s: &mut Settings, index, _| s.switch_workspace(SOURCES[index]))
    .build(k)
    .key("library-source")
}

fn native_sources(s: &Settings, k: &Kit) -> El {
    row()
        .gap(space::S2)
        .items_center()
        .flex_wrap()
        .child(caption(k, "Engines"))
        .children(s.pipes_renderer.is_some().then(|| pipes_choice(s, k)))
        .children(s.drop_renderer.is_some().then(|| milkdrop::choice(s, k)))
        .child(xscreen::choice(s, k))
}

fn pipes_choice(s: &Settings, k: &Kit) -> El {
    Button::new("3D Pipes")
        .variant(if s.workspace == Workspace::Pipes {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .pressed(s.workspace == Workspace::Pipes)
        .on_press(|s: &mut Settings| s.switch_workspace(Workspace::Pipes))
        .build(k)
        .key("pipes-native")
        .press_on_return()
}

fn pipes_library(s: &Settings, k: &Kit) -> El {
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    let edit = |s: &mut Settings, _: &mut Tx| {
        s.invalidate_microphone_prompt();
        s.pipes.touched = true;
        s.request_preview();
    };
    let mut themes = row()
        .flex_wrap()
        .gap(space::S1)
        .role("group")
        .label("Theme");
    let search = Search::new(&s.pipes_search.text);
    let mut shown = 0;
    for (label, theme) in [
        ("Classic", PipesTheme::Classic),
        ("Jade", PipesTheme::Jade),
        ("Everforest", PipesTheme::Everforest),
        ("Cyber", PipesTheme::Cyber),
        ("Copper", PipesTheme::Copper),
        ("Mono", PipesTheme::Mono),
        ("Nord", PipesTheme::Nord),
        ("Sunset", PipesTheme::Sunset),
        ("Tokyo", PipesTheme::Tokyo),
        ("Amber", PipesTheme::Amber),
        ("Vapor", PipesTheme::Vapor),
        ("Aurora", PipesTheme::Aurora),
        ("Catppuccin", PipesTheme::Catppuccin),
        ("Gruvbox", PipesTheme::Gruvbox),
        ("Dracula", PipesTheme::Dracula),
        ("Rose Pine", PipesTheme::Rosepine),
    ]
    .into_iter()
    .filter(|(label, _)| search.matches([*label]))
    {
        shown += 1;
        themes = themes.child(
            crate::displays::choice(k, label, s.pipes.theme == theme, move |s| {
                s.invalidate_microphone_prompt();
                s.pipes.touched = true;
                s.pipes.theme = theme;
                s.request_preview();
            })
            .key(format!("pipes-theme:{label}")),
        );
    }
    if shown == 0 {
        themes = themes.child(caption("No matching themes."));
    }
    let mut joints = row()
        .flex_wrap()
        .gap(space::S1)
        .role("group")
        .label("Joints");
    for (label, joint) in [
        ("Classic", PipesJoints::Classic),
        ("Mixed", PipesJoints::Mixed),
        ("Teapot", PipesJoints::Teapot),
        ("Crystal", PipesJoints::Crystal),
        ("Gear", PipesJoints::Gear),
    ] {
        joints = joints.child(
            crate::displays::choice(k, label, s.pipes.joints == joint, move |s| {
                s.invalidate_microphone_prompt();
                s.pipes.touched = true;
                s.pipes.joints = joint;
                s.request_preview();
            })
            .key(format!("pipes-joints:{label}")),
        );
    }
    let camera_finish = section_card(k, "Camera & Finish")
        .child(caption("Camera"))
        .child(
            SegmentedControl::new(&["Static", "Orbit", "Drift"], Some(s.pipes.camera as usize))
                .label("Camera")
                .fit()
                .on_pick(move |s: &mut Settings, i, tx| {
                    s.pipes.camera =
                        [PipesCamera::Static, PipesCamera::Orbit, PipesCamera::Drift][i];
                    edit(s, tx);
                })
                .build(k),
        )
        .child(caption("Finish"))
        .child(
            SegmentedControl::new(
                &["Glossy", "Matte", "Metallic"],
                Some(s.pipes.finish as usize),
            )
            .label("Finish")
            .fit()
            .on_pick(move |s: &mut Settings, i, tx| {
                s.pipes.finish = [
                    PipesFinish::Glossy,
                    PipesFinish::Matte,
                    PipesFinish::Metallic,
                ][i];
                edit(s, tx);
            })
            .build(k),
        )
        .child(
            row()
                .flex_wrap()
                .gap(space::S3)
                .child(
                    Checkbox::new(s.pipes.wireframe)
                        .label("Wireframe")
                        .on_toggle(|s: &mut Settings| {
                            s.invalidate_microphone_prompt();
                            s.pipes.touched = true;
                            s.pipes.wireframe = !s.pipes.wireframe;
                            s.request_preview();
                        })
                        .build(k)
                        .key("pipes-wireframe"),
                )
                .child(
                    Checkbox::new(s.pipes.glow)
                        .label("Glow")
                        .on_toggle(|s: &mut Settings| {
                            s.invalidate_microphone_prompt();
                            s.pipes.touched = true;
                            s.pipes.glow = !s.pipes.glow;
                            s.request_preview();
                        })
                        .build(k)
                        .key("pipes-glow"),
                ),
        )
        .child(
            row()
                .flex_wrap()
                .gap(space::S2)
                .child(
                    col().child(caption("Camera speed (0.25–4.0)")).child(
                        TextInput::new(&s.pipes.camera_speed)
                            .label("Camera speed (0.25–4.0)")
                            .placeholder("1 (default)")
                            .on_edit(|s: &mut Settings| &mut s.pipes.camera_speed)
                            .on_change(edit)
                            .build(k)
                            .key("pipes-camera-speed")
                            .w(110.),
                    ),
                )
                .child(
                    col().child(caption("Pipe radius (0.5–2.0)")).child(
                        TextInput::new(&s.pipes.radius)
                            .label("Pipe radius (0.5–2.0)")
                            .placeholder("1 (default)")
                            .on_edit(|s: &mut Settings| &mut s.pipes.radius)
                            .on_change(edit)
                            .build(k)
                            .key("pipes-radius")
                            .w(110.),
                    ),
                )
                .child(
                    col().child(caption("Energy pulse (0–2)")).child(
                        TextInput::new(&s.pipes.pulse)
                            .label("Energy pulse (0–2)")
                            .placeholder("0 (off)")
                            .on_edit(|s: &mut Settings| &mut s.pipes.pulse)
                            .on_change(edit)
                            .build(k)
                            .key("pipes-pulse")
                            .w(110.),
                    ),
                ),
        );
    col()
        .min_w(0.)
        .gap(space::S2)
        .child(library_source(s, k))
        .child(native_sources(s, k))
        .child(scenes_bar(s, k))
        .child(
            section_card(k, "Appearance")
                .child(caption("Theme"))
                .child(
                    TextInput::new(&s.pipes_search)
                        .label("Search PaperPipes themes")
                        .placeholder("Search themes")
                        .on_edit(|s: &mut Settings| &mut s.pipes_search)
                        .build(k)
                        .key("pipes-theme-search"),
                )
                .child(themes)
                .child(caption("Joints"))
                .child(joints),
        )
        .child(
            section_card(k, "Motion")
                .child(
                    row()
                        .gap(space::S2)
                        .flex_wrap()
                        .child(
                            col().child(caption("Speed (0.25–4.0)")).child(
                                TextInput::new(&s.pipes.speed)
                                    .label("Speed (0.25–4.0)")
                                    .placeholder("1 (default)")
                                    .on_edit(|s: &mut Settings| &mut s.pipes.speed)
                                    .on_change(edit)
                                    .build(k)
                                    .key("pipes-speed")
                                    .w(110.),
                            ),
                        )
                        .child(
                            col().child(caption("Pipes (1–8)")).child(
                                TextInput::new(&s.pipes.pipe_count)
                                    .label("Pipes (1–8)")
                                    .placeholder("1 (default)")
                                    .on_edit(|s: &mut Settings| &mut s.pipes.pipe_count)
                                    .on_change(edit)
                                    .build(k)
                                    .key("pipes-count")
                                    .w(110.),
                            ),
                        ),
                )
                .child(caption("Seed (optional)"))
                .child(
                    TextInput::new(&s.pipes.seed)
                        .label("Optional seed")
                        .placeholder("Random when blank")
                        .on_edit(|s: &mut Settings| &mut s.pipes.seed)
                        .on_change(edit)
                        .build(k)
                        .key("pipes-seed"),
                ),
        )
        .child(camera_finish)
        .child(
            section_card(k, "Audio reactivity")
                .child(
                    crate::audio_preferences::MODES[..3].iter().fold(
                        row()
                            .gap(space::S1)
                            .flex_wrap()
                            .role("group")
                            .label("Audio reactivity"),
                        |choices, &(label, mode)| {
                            choices.child(
                                crate::displays::choice(
                                    k,
                                    label,
                                    s.pipes.audio == mode,
                                    move |s| {
                                        s.mark_audio_edit(AudioEdit::PipesMode);
                                        s.invalidate_microphone_prompt();
                                        s.pipes.touched = true;
                                        s.pipes.audio = mode;
                                        if mode != AudioMode::SystemPlayback {
                                            s.pipes.audio_app = Default::default();
                                        }
                                    },
                                )
                                .key(format!("pipes-audio:{label}")),
                            )
                        },
                    ),
                )
                .children((s.pipes.audio == AudioMode::SystemPlayback).then(|| {
                    crate::audio_app::picker(
                        s,
                        k,
                        "pipes-audio-app",
                        &s.pipes.audio_app,
                        |s| &mut s.pipes.audio_app,
                        |s| {
                            s.mark_audio_edit(AudioEdit::PipesMode);
                            s.invalidate_microphone_prompt();
                            s.pipes.touched = true;
                        },
                    )
                }))
                .child(caption(
                    "Preview does not use audio devices. Microphone capture requires confirmation.",
                ))
                .child(crate::audio_editor::beat_clock_row(
                    k,
                    &s.pipes.beat_clock,
                    "pipes",
                    |s| {
                        s.invalidate_microphone_prompt();
                        s.pipes.touched = true;
                        s.pipes.beat_clock.enabled = !s.pipes.beat_clock.enabled;
                    },
                    |s| &mut s.pipes.beat_clock.port,
                    |s, _| {
                        s.invalidate_microphone_prompt();
                        s.pipes.touched = true;
                    },
                )),
        )
        .children(s.pipes.engine().err().map(caption))
}

fn pipes_details(s: &Settings, k: &Kit) -> El {
    use crate::displays::choice;
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let mut targets = row()
        .flex_wrap()
        .gap(space::S2)
        .role("group")
        .label("Apply to");
    let select = |s: &mut Settings, output| {
        s.invalidate_microphone_prompt();
        s.pipes.touched = true;
        s.pipes.output = output;
    };
    targets = targets.child(
        choice(
            k,
            "All Displays",
            s.pipes.output == DisplayTarget::All,
            move |s| select(s, DisplayTarget::All),
        )
        .key("pipes-all-displays"),
    );
    for connector in s
        .outputs
        .iter()
        .filter(|_| crate::displays::legacy_target_choices(s))
    {
        let output = DisplayTarget::Named(connector.clone());
        targets = targets.child(choice(
            k,
            if connector == "All Displays" {
                "Connector: All Displays"
            } else {
                connector
            },
            s.pipes.output == output,
            move |s| select(s, output.clone()),
        ));
    }
    targets = targets.child(crate::displays::per_monitor_choice(s, k));
    if let DisplayTarget::Named(name) = &s.pipes.output
        && !s.outputs.contains(name)
    {
        targets = targets.child(caption(&format!("Unavailable: {name} (still selected)")));
    }
    col()
        .w_full()
        .min_w(0.)
        .gap(space::S2)
        .child(preview_card(s, k, 272.))
        .child(fold(
            k,
            "Hardware & Displays",
            s.folds.hardware,
            s.pipes.output.label(),
            |s, _| s.folds.hardware = !s.folds.hardware,
            || {
                col()
                    .gap(space::S2)
                    .children(
                        (s.per_monitor || crate::displays::replacing_assignments(s))
                            .then(|| crate::displays::wallpaper_targets(s, k)),
                    )
                    .children((!s.per_monitor).then_some(targets))
                    .child(
                        row()
                            .flex_wrap()
                            .items_center()
                            .gap(space::S2)
                            .child(caption("FPS cap (optional)"))
                            .child(
                                TextInput::new(&s.pipes.rate)
                                    .label("FPS cap")
                                    .placeholder("1 to 360")
                                    .width(Some(110.))
                                    .on_edit(|s: &mut Settings| &mut s.pipes.rate)
                                    .on_change(|s: &mut Settings, _| {
                                        s.invalidate_microphone_prompt();
                                        s.pipes.touched = true;
                                    })
                                    .build(k)
                                    .key("pipes-fps-cap"),
                            ),
                    )
            },
        ))
}

fn live_preview_toggle(s: &Settings, k: &Kit) -> El {
    let native = s.workspace.is_native();
    let disabled = s
        .live_preview
        .as_ref()
        .is_none_or(|live| !native && !live.supports_glsl)
        || s.quiet.blocks_playback()
        || s.quiet_starting
        || (native && (s.playback == Playback::Paused || s.native_preview_pausing));
    let active = !disabled && !s.still_only && !s.previews_suppressed();
    let live = Button::new("Live preview")
        .variant(ButtonVariant::Neutral)
        .disabled(disabled)
        .pressed(active)
        .on_press(|s: &mut Settings| {
            if !s.quiet.blocks_playback() && !s.quiet_starting {
                s.still_only = !s.still_only && !s.preview_needs_choice;
                if s.still_only {
                    s.test_beat = false;
                }
                s.request_preview();
            }
        })
        .build(k)
        .key("Live preview")
        .press_on_return();
    let beat = Button::new("Test beat")
        .variant(ButtonVariant::Neutral)
        .disabled(disabled)
        .pressed(active && s.test_beat)
        .on_press(|s: &mut Settings| {
            if !s.quiet.blocks_playback() && !s.quiet_starting {
                s.test_beat = !s.test_beat || s.still_only || s.preview_needs_choice;
                s.still_only = false;
                s.request_preview();
            }
        })
        .build(k)
        .key("Test beat")
        .press_on_return();
    row()
        .flex_wrap()
        .gap(space::S1)
        .child(live)
        .children((!native).then_some(beat))
}

pub(super) fn preview_meter(s: &Settings, k: &Kit) -> Option<El> {
    Some(meter_bars(k, "meter", s.meter.as_ref()?).key("beat-meter"))
}

fn meter_bars(k: &Kit, key: &str, bars: &[rune::Pixels; 4]) -> El {
    let mut meter = row().gap(space::S2).flex_wrap();
    for (label, pixels) in crate::live_meter::LABELS.into_iter().zip(bars) {
        meter = meter.child(
            col()
                .gap(space::S1)
                .child(text(label).font(k.ty.ui).color(k.c.text_base))
                .child(
                    rune::el()
                        .key(format!("{key}-{label}"))
                        .size(56., 6.)
                        .pixels(pixels),
                ),
        );
    }
    meter
}

fn preview_card(s: &Settings, k: &Kit, preview_width: f32) -> El {
    let native = match s.workspace {
        Workspace::Pipes => Some(("3D Pipes preview", "Preview 3D Pipes")),
        Workspace::Drop => Some(("MilkDrop preview", "Preview MilkDrop")),
        Workspace::PaperX => Some(("XScreenSaver preview", "Preview XScreenSaver")),
        _ => None,
    };
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(space::S2)
        .child(
            text(native.map_or("Shader preview", |(title, _)| title))
                .role("heading")
                .font(k.ty.body_medium)
                .color(k.c.text_base),
        )
        .children((native.is_none() || s.live_preview.is_some()).then(|| live_preview_toggle(s, k)))
        .children(
            s.available()
                .filter(|_| native.is_none() && (!s.editor.open || s.editor.is_copy()))
                .map(|path| favorite_button(s, k, favorites::local(path), "local-star", |_, _| {})),
        )
        .children(
            native
                .filter(|_| {
                    s.preview_needs_choice && !s.quiet.blocks_playback() && !s.quiet_starting
                })
                .map(|(_, action)| compact_button(k, action, |s, _| s.request_preview())),
        );
    let bundled_preview = s.tidelines_still.as_ref().filter(|_| {
        native.is_none()
            && !s.previews_suppressed()
            && !s
                .live_generation
                .as_ref()
                .is_some_and(|generation| generation.document == Document::New)
            && !s
                .still_attempt
                .as_ref()
                .is_some_and(|request| request.document == Document::New)
            && s.available()
                .is_some_and(|path| s.listing.tidelines.contains(path))
    });
    let preview = s.preview_image.as_ref().or(bundled_preview);
    let mut viewport = col()
        .key("shader-preview")
        .min_w(0.)
        .gap(space::S1)
        .padding(space::S2)
        .fill(k.c.bg_base)
        .border(1., k.c.border_muted)
        .radius(8.)
        .child(header);
    viewport = if let Some(still) = preview {
        viewport
            .child(
                rune::el()
                    .w_full()
                    .max_w(preview_width)
                    .aspect_ratio(16. / 9.)
                    .pixels_fit(still, rune::SurfaceFit::Fit),
            )
            .children((s.preview_image.is_none()).then(|| {
                caption("Tidelines · Silent still. Brightness and playback effects not shown.")
            }))
    } else {
        viewport.child(
            col()
                .w_full()
                .max_w(preview_width)
                .aspect_ratio(16. / 9.)
                .fill(k.c.bg_base)
                .padding(space::S3)
                .child(caption(if s.quiet.blocks_playback() || s.quiet_starting {
                    "Automatic previews are stopped for Quiet mode."
                } else {
                    if native.is_some() {
                        "Silent still preview; wallpaper unchanged."
                    } else {
                        "Select a shader to preview it here."
                    }
                })),
        )
    };
    viewport = viewport.children(preview_meter(s, k));
    if !s.preview_notice.is_empty() {
        viewport = viewport.child(caption(&s.preview_notice).live_region(LiveRegion::Polite));
    }
    if native.is_none()
        && let Some(notice) = &library_confirmed_notice(s)
    {
        viewport = viewport.child(
            caption(notice)
                .key("library-confirmed-shader")
                .live_region(LiveRegion::Polite),
        );
    }
    viewport
}

pub(super) fn shader_label<'a>(s: &'a Settings, path: &'a Path) -> &'a str {
    s.listing
        .labels
        .get(path)
        .map(String::as_str)
        .unwrap_or_else(|| name(path))
}

fn visible_local(s: &Settings) -> impl Iterator<Item = &PathBuf> {
    let query = Search::new(&s.library_search.text);
    s.listing.picker_files().filter(move |path| {
        (!s.library_favorites_only || s.favorites.contains(&favorites::local(path)))
            && query.matches(
                [
                    shader_label(s, path),
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default(),
                ]
                .into_iter()
                .chain(
                    s.listing
                        .metadata
                        .get(*path)
                        .into_iter()
                        .flat_map(|fields| fields.iter().map(String::as_str)),
                )
                .chain((!crate::bundle::path(path)).then_some("single-pass GLSL")),
            )
    })
}

fn shuffle_local(s: &mut Settings, tx: &mut Tx) {
    let next = favorites::shuffle(visible_local(s), |path| s.selected() == Some(*path)).cloned();
    if let Some(path) = next {
        crate::editor::select(s, tx, path.clone());
        if s.selected() == Some(&path) {
            tx.scroll_into_view_in("shader-list", path.to_string_lossy());
        }
    }
}

fn local_shuffle_enabled(s: &Settings) -> bool {
    visible_local(s).any(|path| s.selected() != Some(path))
}

fn clear_local_search(s: &mut Settings, tx: &mut Tx) {
    s.library_search = rune::TextEdit::default();
    tx.scroll_to_y("shader-list", 0.);
    tx.focus("library-search", true);
}

fn library(s: &Settings, k: &Kit, wide: bool) -> El {
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let query = s.library_search.text.trim();
    let mut files = visible_local(s).peekable();
    let mut library = col()
        .key("shader-library")
        .min_w(0.)
        .gap(space::S2)
        .child(library_source(s, k))
        .child(native_sources(s, k))
        .child(scenes_bar(s, k))
        .child(
            row()
                .gap(space::S1)
                .items_center()
                .child(
                    TextInput::new(&s.library_search)
                        .label("Search shaders")
                        .placeholder("Search shaders…")
                        .on_edit(|s: &mut Settings| &mut s.library_search)
                        .on_change(|_: &mut Settings, tx| tx.scroll_to_y("shader-list", 0.))
                        .build(k)
                        .key("library-search")
                        .grow(1.)
                        .min_w(0.),
                )
                .children((!s.library_search.text.is_empty()).then(|| {
                    compact_button(k, "Clear", clear_local_search).key("clear-library-search")
                }))
                .child(
                    favorites_filter(s.library_favorites_only)
                        .on_press_tx(|s: &mut Settings, tx| {
                            s.library_favorites_only = !s.library_favorites_only;
                            tx.scroll_to_y("shader-list", 0.);
                        })
                        .build(k)
                        .key("local-favorites")
                        .press_on_return(),
                )
                .child(
                    shuffle_button(!local_shuffle_enabled(s))
                        .on_press_tx(shuffle_local)
                        .build(k)
                        .key("local-shuffle")
                        .press_on_return(),
                ),
        );
    if !s.favorites_notice.is_empty() {
        library = library.child(caption(&s.favorites_notice).live_region(LiveRegion::Polite));
    }
    if !s.listing.unavailable.is_empty() {
        library = library.child(caption("Some folders are unavailable. Check Manage folders; the library will retry automatically."));
    }
    let mut shader_list = col().min_w(0.).gap(space::S1);
    if files.peek().is_none() && s.library_favorites_only {
        shader_list = shader_list.child(
            caption("No matching favorites.")
                .key("library-search-empty")
                .live_region(LiveRegion::Polite),
        );
    } else if files.peek().is_none() && !query.is_empty() {
        shader_list = shader_list.child(
            caption(&format!("No shaders match \"{query}\""))
                .key("library-search-empty")
                .live_region(LiveRegion::Polite),
        );
    } else if files.peek().is_none() {
        shader_list = shader_list.child(
            text(format!(
                "Add .glsl or .ptbundle files to {}. They will appear here.",
                s.library.display()
            ))
            .wrap()
            .font(k.ty.body_medium)
            .color(k.c.text_base),
        );
    }
    for path in files {
        let selected = s.draft.as_ref().or(s.confirmed_shader.as_ref()) == Some(path);
        let chosen = path.clone();
        shader_list = shader_list.child(
            Button::new(shader_label(s, path))
                .variant(if selected {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::GhostMuted
                })
                .pressed(selected)
                .on_press_tx(move |s: &mut Settings, tx| {
                    crate::editor::select(s, tx, chosen.clone());
                })
                .build(k)
                .w_full()
                .justify_start()
                .key(path.to_string_lossy().into_owned())
                .press_on_return(),
        );
    }
    let list = col()
        .key("shader-list")
        .min_w(0.)
        .scroll(ScrollSpec::default())
        .child(shader_list.w_full());
    library = library.child(if wide {
        list.grow(1.).min_h(0.)
    } else {
        list.max_h(220.)
    });
    let mut library_actions = row().gap(space::S2).flex_wrap();
    if !s.editor.open || (s.editor.is_copy() && !s.editor.dirty()) {
        library_actions = library_actions.child(compact_button(k, "New Shader", |s, tx| {
            s.copy_request = None;
            s.copy_notice.clear();
            s.saved_shader_notice.clear();
            s.editor.begin_new();
            s.sync_live_preview();
            tx.focus("shader-name", true);
            tx.scroll_into_view("shader-name");
        }));
    }
    library_actions = library_actions.child(
        Button::new("Import GLSL / Shadertoy")
            .control_size(ControlSize::Small)
            .disabled(s.editor.open && s.editor.dirty())
            .on_press_tx(crate::glsl_import::open)
            .build(k)
            .key("Import GLSL / Shadertoy")
            .press_on_return(),
    );
    library_actions = library_actions.child(compact_button(
        k,
        "Import Image + Common",
        crate::common_import::open,
    ));
    library_actions = library_actions.child(compact_button(k, "Manage folders", manage_folders));
    library_actions = library_actions.child(compact_button(
        k,
        "Open in file browser",
        crate::folders::open_in_file_browser,
    ));
    if crate::editor::can_move(s) {
        library_actions = library_actions.child(compact_button(
            k,
            "Move to .deleted",
            crate::editor::confirm_move,
        ));
    }
    library = library.child(library_actions);
    if !s.folders.file_browser_notice().is_empty() {
        library =
            library.child(caption(s.folders.file_browser_notice()).live_region(LiveRegion::Polite));
    }
    if !s.copy_notice.is_empty() {
        library = library.child(caption(&s.copy_notice).live_region(LiveRegion::Polite));
    }
    if !s.saved_shader_notice.is_empty() {
        library = library.child(caption(&s.saved_shader_notice).live_region(LiveRegion::Polite));
    }
    library
}

fn compact_button(k: &Kit, label: &str, act: impl Fn(&mut Settings, &mut Tx) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .on_press_tx(act)
        .build(k)
        .key(label)
        .press_on_return()
}

pub(super) fn favorite_button(
    s: &Settings,
    k: &Kit,
    id: String,
    key: &str,
    after: impl Fn(&mut Settings, &mut Tx) + 'static,
) -> El {
    let starred = s.favorites.contains(&id);
    let action = if starred {
        "Remove from favorites"
    } else {
        "Add to favorites"
    };
    Button::new(action)
        .label_with(move |font, ink| text(if starred { "★" } else { "☆" }).font(font).color(ink))
        .help(action)
        .pressed(starred)
        .on_press_tx(move |s: &mut Settings, tx| {
            s.toggle_favorite(id.clone());
            after(s, tx);
        })
        .build(k)
        .key(key)
        .press_on_return()
}

pub(super) fn favorites_filter(on: bool) -> Button {
    Button::new("★ Favorites")
        .variant(if on {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .control_size(ControlSize::Small)
        .pressed(on)
}

pub(super) fn shuffle_button(disabled: bool) -> Button {
    Button::new("Shuffle")
        .help("Preview another matching shader without applying it")
        .control_size(ControlSize::Small)
        .disabled(disabled)
}

fn manage_folders(s: &mut Settings, tx: &mut Tx) {
    s.copy_request = None;
    s.copy_focus = false;
    s.copy_notice.clear();
    s.folders.open = true;
    s.sync_live_preview();
    tx.focus("choose-folder", true);
}

pub(super) fn brightness(s: &Settings, k: &Kit) -> El {
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let mut brightness = row().items_center().flex_wrap().gap(space::S2).child(
        compact_button(k, "Brightness", |s, _| {
            s.brightness_open = !s.brightness_open
        })
        .expanded(s.brightness_open)
        .description("Wallpaper RGB, 0–100%. Does not change monitor brightness or opacity."),
    );
    if s.brightness_open {
        brightness = brightness
            .child(
                rune_kit::TextInput::new(&s.brightness.0)
                    .label("Wallpaper brightness percent")
                    .width(Some(72.))
                    .on_edit(|s: &mut Settings| &mut s.brightness.0)
                    .on_change(|s: &mut Settings, _| {
                        s.edit_preference(Preference::Brightness);
                        s.refresh_test_beat();
                    })
                    .build(k)
                    .key("brightness-percent"),
            )
            .child(compact_button(k, "Reset to 100%", |s, _| {
                if s.brightness.0.text != "100" {
                    s.edit_preference(Preference::Brightness);
                    s.brightness = Default::default();
                    s.refresh_test_beat();
                }
            }));
    } else {
        brightness = brightness.child(caption(&format!("{}%", s.brightness.0.text)));
    }
    brightness
}

fn startup(s: &Settings, k: &Kit) -> El {
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let mut startup = section_card(k, "Tray & Startup");
    if s.login.managed_tray {
        startup = startup.child(caption(crate::login::MANAGED_TRAY_NOTICE));
    }
    if let Some(notice) = s.login.notice() {
        startup = startup.child(caption(notice));
    }
    if let Some(action) = s.login.action() {
        startup = startup.child(
            row().flex_wrap().child(
                Button::new(action.label())
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Large)
                    .on_press(move |s: &mut Settings| {
                        s.login_notice = s
                            .login
                            .change(action)
                            .map(str::to_owned)
                            .unwrap_or_else(|e| format!("Tray login: {e}"));
                    })
                    .build(k)
                    .key("tray-login")
                    .press_on_return(),
            ),
        );
    }
    startup.child(
        text(&s.login_notice)
            .wrap()
            .live_region(LiveRegion::Polite)
            .font(k.ty.ui)
            .color(k.c.text_base),
    )
}

fn available_update(summary: &str) -> String {
    if summary.is_empty() {
        "Update available".into()
    } else {
        format!("Update available: {summary}")
    }
}

fn updates_card(s: &Settings, k: &Kit) -> Option<El> {
    s.updater.as_ref()?;
    let state = &s.update_state;
    let status = match state {
        UpdateState::Idle => "Not checked yet".into(),
        UpdateState::Checking => "Checking for updates…".into(),
        UpdateState::UpToDate => "Up to date".into(),
        UpdateState::Available(summary) => available_update(summary),
        UpdateState::Updating => "Installing update…".into(),
        UpdateState::RestartReady(_) => {
            "Update installed — restart RunePaper to use the new version".into()
        }
        UpdateState::Restarting => "Restarting RunePaper…".into(),
        UpdateState::Error(message) => message.clone(),
    };
    let mut actions = row().gap(space::S2).flex_wrap().child(
        compact_button(k, "Check for updates", |s, _| {
            s.request_update(UpdateRequest::Check);
        })
        .disabled(state.busy()),
    );
    match state {
        UpdateState::RestartReady(_) => {
            actions = actions.child(compact_button(
                k,
                "Restart RunePaper",
                Settings::restart_for_update,
            ));
        }
        UpdateState::Available(_) => {
            actions = actions.child(compact_button(
                k,
                "Install update",
                Settings::install_update,
            ));
        }
        _ => (),
    }
    Some(
        section_card(k, "Updates")
            .key("updates-card")
            .child(caption(k, "Install prebuilt updates at runtime without rebuilding NixOS. Running wallpapers stay active until you restart."))
            .child(text(&status).key("update-status").font(k.ty.body_medium).color(k.c.text_base).wrap().live_region(LiveRegion::Polite))
            .children((s.quiet != Quiet::Off || s.quiet_starting).then(|| {
                caption(k, "Automatic update checks are paused while Quiet mode is on or unavailable. You can still check manually.")
            }))
            .child(actions)
    )
}

fn app_settings(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    let quiet = section_card(k, "Quiet Mode")
        .child(caption(k, "Quiet mode stops wallpaper rendering, audio capture, and automatic previews across RunePaper until you turn it off."))
        .child(text(s.quiet.status()).font(k.ty.body_medium).color(k.c.text_base).wrap())
        .children((s.quiet != Quiet::Unavailable).then(|| row().flex_wrap().child(
            Button::new(s.quiet.toggle_label())
                .variant(ButtonVariant::Neutral)
                .disabled(s.playback_switch_disabled() && s.save_stop.is_none())
                .on_press(Settings::toggle_quiet)
                .build(k)
                .key("quiet-mode")
                .press_on_return(),
        )));
    let local_target = s.available().and_then(|p| p.file_name()).map_or_else(
        || "No Local shader selected. Choose one in Wallpaper → Local.".into(),
        |file| format!("Selected Local shader: {}", file.to_string_lossy()),
    );
    let screensaver = section_card(k, "Screensaver & Lock Screen")
        .child(caption(k, &local_target).key("screensaver-local-target"))
        .child(
            row().flex_wrap().child(
                compact_button(k, "Use current shader as screensaver", |s, _| {
                    s.use_as_screensaver()
                })
                .disabled(s.available().is_none() || s.screensaver_pending),
            ),
        )
        .children((!s.screensaver_notice.is_empty()).then(|| {
            caption(k, &s.screensaver_notice)
                .key("screensaver-status")
                .live_region(LiveRegion::Polite)
        }))
        .child(crate::lock_export::library(s, k))
        .child(crate::screensaver_settings::view(s, k))
        .child(crate::lock_export::settings(s, k));
    let folders =
        section_card(k, "Shader Library Folders")
            .child(caption(
                k,
                "Choose where RunePaper looks for local shaders and bundles.",
            ))
            .child(
                row()
                    .flex_wrap()
                    .gap(space::S2)
                    .child(compact_button(k, "Manage folders", manage_folders))
                    .child(compact_button(
                        k,
                        "Open in file browser",
                        crate::folders::open_in_file_browser,
                    )),
            )
            .children((!s.folders.file_browser_notice().is_empty()).then(|| {
                caption(k, s.folders.file_browser_notice()).live_region(LiveRegion::Polite)
            }));
    col()
        .w_full()
        .gap(space::S3)
        .child(quiet)
        .children(updates_card(s, k))
        .child(startup(s, k))
        .child(screensaver)
        .child(folders)
        .child(performance::view(s, k, layer))
}

fn meter_controls(s: &Settings, k: &Kit, page: Page) -> El {
    col()
        .gap(space::S2)
        .child(
            row().child(
                crate::displays::choice(k, "Live desktop meter", s.live_meter_opt_in, |s| {
                    s.live_meter_opt_in = !s.live_meter_opt_in;
                    s.sync_meter_demand();
                })
                .key("live-desktop-meter-toggle"),
            ),
        )
        .children((s.meter_panel_mounted() && s.page == page).then(|| {
            meter_bars(k, "live-meter", s.live_meter.bars())
                .key("live-meter-bars")
                .drawn_rect_into(&s.meter_geometry.bars)
                .on_visible(move |s: &mut Settings, _, tx| s.observe_meter(page, tx))
                .on_drawn_layout_tx(move |s: &mut Settings, _, tx| s.observe_meter(page, tx))
        }))
        .children(
            (page == Page::Experimental && s.live_meter_opt_in && !s.meter_available()).then(
                || {
                    caption(
                        k,
                        "Waiting for a PaperToy wallpaper running with System playback audio.",
                    )
                },
            ),
        )
}

fn meter_viewport(pane: El, s: &Settings, page: Page) -> El {
    pane.drawn_rect_into(&s.meter_geometry.viewport)
        .on_drawn_layout_tx(move |s: &mut Settings, _, tx| s.observe_meter(page, tx))
}

fn experimental(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    let meter = section_card(k, "Live Desktop Audio Meter")
        .child(caption(k, "Read low-rate Bass, Mid, Treble, and Kick levels from an active PaperToy wallpaper using System playback. No extra PipeWire streams are opened. This opt-in lasts until RunePaper quits."))
        .child(meter_controls(s, k, Page::Experimental));
    let mut engines = section_card(k, "External Engines");
    for (binary, name, path, jump, workspace, hint) in [
        (
            "paperpipes",
            "paperpipes · 3D Pipes",
            &s.pipes_renderer,
            "Open 3D Pipes",
            Workspace::Pipes,
            "Install paperpipes, then reopen RunePaper with --pipes-renderer PATH or set programs.papertoy.pipesPackage.",
        ),
        (
            "paperdrop",
            "paperdrop · MilkDrop",
            &s.drop_renderer,
            "Open MilkDrop",
            Workspace::Drop,
            "Install paperdrop, then reopen RunePaper with --drop-renderer PATH or set programs.papertoy.dropPackage.",
        ),
        (
            "paperx",
            "paperx · XScreenSaver",
            &s.paperx_renderer,
            "Open XScreenSaver",
            Workspace::PaperX,
            crate::paperx::MISSING,
        ),
    ] {
        engines = engines.child(
            col()
                .gap(space::S1)
                .child(text(name).font(k.ty.body_medium).color(k.c.text_base))
                .child(if let Some(path) = path {
                    col()
                        .gap(space::S1)
                        .child(
                            caption(k, &path.display().to_string())
                                .key(format!("engine-path:{binary}")),
                        )
                        .child(row().child(compact_button_to_workspace(k, jump, workspace)))
                } else {
                    caption(k, hint).key(format!("engine-hint:{binary}"))
                }),
        );
    }
    col()
        .w_full()
        .gap(space::S3)
        .child(meter)
        .child(crate::video_export::card(s, k, layer))
        .child(engines)
        .child(crate::displays::diagnostics(s, k))
}

fn compact_button_to_workspace(k: &Kit, label: &str, workspace: Workspace) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .on_press(move |s: &mut Settings| {
            s.switch_workspace(workspace);
            s.switch_page(Page::Wallpaper);
        })
        .build(k)
        .key(label)
        .press_on_return()
}

fn fold(
    k: &Kit,
    label: &str,
    open: bool,
    summary: &str,
    toggle: fn(&mut Settings, &mut Tx),
    body: impl FnOnce() -> El,
) -> El {
    let header = if open {
        format!("-  {label}")
    } else {
        format!("+  {label} · {summary}")
    };
    col()
        .w_full()
        .min_w(0.)
        .gap(space::S1)
        .child(
            compact_button(k, &header, toggle)
                .key(label)
                .label(label)
                .description(if open { "" } else { summary })
                .expanded(open)
                .w_full()
                .justify_start(),
        )
        .children(open.then(body))
}

fn details(s: &Settings, k: &Kit, height: f32) -> El {
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let audio = || {
        col()
            .gap(space::S3)
            .children(
                (!s.supports_wallpaper_audio && s.meter_available())
                    .then(|| meter_controls(s, k, Page::Wallpaper)),
            )
            .children(s.supports_wallpaper_audio.then(|| audio_controls(s, k)))
            .child(
                section_card(k, "Shader Channel & Overrides")
                    .children(
                        (s.supports_wallpaper_audio && s.audio != AudioMode::Off)
                            .then(|| crate::audio_editor::global_channel(s, k)),
                    )
                    .children(crate::shader_preferences::view(s, k))
                    .children(crate::audio_editor::item_view(s, k)),
            )
    };
    let editor = || {
        if s.editor.open {
            crate::editor::view(s, k, (height - 226.).clamp(84., 256.))
        } else {
            caption(&s.copy_notice)
        }
    };
    // Leave the first display and audio controls in view in shorter windows.
    let preview_width = if height < 680. {
        208.
    } else if height < 770. {
        244.
    } else {
        272.
    };
    col()
        .w_full()
        .min_w(0.)
        .gap(space::S2)
        .child(preview_card(s, k, preview_width))
        .child(fold(
            k,
            "Hardware & Displays",
            s.folds.hardware,
            s.output
                .as_ref()
                .map_or("Choose displays", DisplayTarget::label),
            |s, _| s.folds.hardware = !s.folds.hardware,
            || crate::displays::view(s, k),
        ))
        .child(fold(
            k,
            "Shader & Audio",
            s.folds.audio,
            if s.supports_wallpaper_audio {
                crate::audio_preferences::label(s.audio)
            } else {
                "Shader preferences"
            },
            |s, _| {
                s.folds.audio = !s.folds.audio;
                s.sync_meter_demand();
            },
            audio,
        ))
        .child(fold(
            k,
            "Code Editor",
            s.editor.open || s.copy_focus,
            "GLSL source",
            crate::editor::toggle,
            editor,
        ))
}

fn footer(s: &Settings, k: &Kit, gutter: f32, width: f32) -> El {
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let pipes = s.workspace == Workspace::Pipes;
    let drop = s.workspace == Workspace::Drop;
    let paperx = s.workspace == Workspace::PaperX;
    let draft = if pipes {
        "3D Pipes"
    } else if drop {
        "MilkDrop"
    } else if paperx {
        match s.paperx_draft.mode {
            xscreen::Mode::Fixed => &s.paperx_draft.hack,
            xscreen::Mode::Seconds => "XScreenSaver: every N seconds",
            xscreen::Mode::Bars => "XScreenSaver: every N bars",
        }
    } else {
        s.selected().map_or("None", |p| shader_label(s, p))
    };
    let target = if pipes {
        s.pipes.output.label()
    } else if drop {
        s.drop_draft.output.label()
    } else if paperx {
        s.paperx_draft.output.label()
    } else {
        s.output.as_ref().map_or("None", DisplayTarget::label)
    };
    let audio_summary = if !s.workspace.is_native() && s.supports_wallpaper_audio {
        format!(
            " · Draft audio: {}",
            crate::audio_preferences::label(s.draft_audio_mode())
        )
    } else {
        String::new()
    };
    let mut draft = col()
        .gap(space::S1)
        .child(
            text(format!("Draft: {draft}"))
                .wrap()
                .font(k.ty.body_medium)
                .color(k.c.text_base),
        )
        .child(caption(&if pipes {
            format!(
                "Display: {target} · Draft audio: {}",
                crate::audio_preferences::label(s.pipes.audio)
            )
        } else if drop {
            format!(
                "Display: {target} · Draft audio: {}",
                crate::audio_preferences::label(s.drop_draft.audio())
            )
        } else if paperx {
            format!("Display: {target} · XScreenSaver")
        } else {
            format!(
                "Display: {target} · Brightness: {}%{audio_summary}",
                s.brightness.0.text
            )
        }));
    if !pipes
        && !drop
        && !paperx
        && let Some(missing) = s.draft.as_ref().filter(|_| s.available().is_none())
    {
        draft = draft.child(caption(&format!(
            "Cannot read {} from the library. Restore the file, add its folder again, or choose another shader to apply.",
            missing.display()
        )));
    }
    let current = col()
        .gap(space::S1)
        .child(
            text(if let Some(mode) = s.live_microphone() {
                if mode == AudioMode::Microphone {
                    "Running: Microphone capture requested"
                } else {
                    "Running: System + Microphone capture requested"
                }
            } else if s.status_kind.pending() {
                "Wallpaper status"
            } else {
                match s.playback {
                    Playback::Running => "Wallpaper running",
                    Playback::Paused => "Wallpaper paused",
                    Playback::Idle => "Wallpaper status",
                }
            })
            .font(k.ty.body_medium)
            .color(k.c.text_base)
            .wrap()
            .live_region(LiveRegion::Polite),
        )
        .child(
            text(&s.status)
                .key("renderer-status")
                .w_full()
                .wrap()
                // Don't broadcast a routine playback wait. The button exposes
                // it immediately; results not on that control use this region.
                .live_region(if s.status_kind.describes_playback() {
                    LiveRegion::Off
                } else {
                    LiveRegion::Polite
                })
                .font(k.ty.ui)
                .color(k.c.text_base),
        );
    let summary = if s.page != Page::Wallpaper {
        current
    } else if width >= COMPACT_WIDTH {
        row()
            .w_full()
            .gap(space::S6)
            .child(draft.w(0.).grow(1.).min_w(0.))
            .child(current.w(0.).grow(1.).min_w(0.))
    } else {
        col().w_full().gap(space::S2).child(draft).child(current)
    };
    let controls = row()
        .justify_end()
        .gap(space::S2)
        .flex_wrap()
        .children(
            (s.retry && !s.quiet.blocks_playback())
                .then(|| compact_button(k, "Retry", |s, _| s.send(Action::Retry))),
        )
        .child(window_actions(k));
    let footer = col()
        .w_full()
        .px(gutter)
        .py(space::S1)
        .gap(space::S1)
        .fill(k.c.bg_base)
        .border_sides([1., 0., 0., 0.], k.c.border_muted);
    if width >= 800. {
        footer.child(
            row()
                .w_full()
                .items_center()
                .gap(space::S3)
                .child(summary.grow(1.).min_w(0.))
                .child(controls),
        )
    } else {
        footer.child(summary).child(controls.w_full())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_timer_suspends_in_quiet_or_pause_and_skips_microphone_scenes() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(2);
        let (clock, plans) = std::sync::mpsc::channel();
        let mut first = crate::scenes::tests::shader();
        let Engine::PaperToy { audio, .. } = &mut first.engine else {
            unreachable!()
        };
        audio.mode = AudioMode::Off;
        let mut mic = first.clone();
        let Engine::PaperToy { audio, .. } = &mut mic.engine else {
            unreachable!()
        };
        audio.mode = AudioMode::Microphone;
        let mut next = first.clone();
        next.render.fps_cap = Some(37);
        let mut s = Settings {
            generation: 1,
            worker: Some(worker),
            playlist_clock: Some(clock),
            playlist_launcher: Some(Playlist {
                enabled: true,
                source: PlaylistSource::Scenes,
                interval_minutes: 5,
            }),
            playback: Playback::Running,
            saved_wallpaper: Some(first.clone().into()),
            ..Settings::default()
        };
        for (name, profile) in [("A", first), ("B", mic.clone()), ("C", next.clone())] {
            s.scenes.insert(name, profile.into(), |_| Ok(())).unwrap();
        }
        let now = Instant::now();
        s.sync_playlist_clock(now);
        let deadline = now + Duration::from_secs(300);
        assert_eq!(plans.try_recv(), Ok(Some(deadline)));
        s.playlist_tick(deadline, deadline - Duration::from_secs(1));
        assert!(jobs.try_recv().is_err());
        for quiet in [Quiet::On, Quiet::Unavailable] {
            s.quiet = quiet;
            s.sync_playlist_clock(now);
            assert!(!s.playlist_next_enabled());
            assert!(!s.playlist_next(false));
            s.playlist_tick(deadline, deadline);
            assert!(jobs.try_recv().is_err());
        }
        s.quiet = Quiet::Off;
        s.playback = Playback::Paused;
        s.sync_playlist_clock(now);
        assert!(!s.playlist_next_enabled());
        s.playback = Playback::Running;
        s.sync_playlist_clock(now + Duration::from_secs(1));
        let resumed = deadline + Duration::from_secs(1);
        s.playlist_tick(deadline, resumed);
        assert!(jobs.try_recv().is_err(), "old deadline survived pause");
        s.playlist_tick(resumed, resumed);
        assert!(
            matches!(jobs.try_recv(), Ok(Job(2, Action::PlaylistNext(action, true), _))
            if matches!(*action, Action::ApplyScene(ref wallpaper) if wallpaper == &next))
        );
        s.status_kind = StatusKind::Notice;
        s.playlist_cursor = None;
        assert!(
            s.playlist_next(false),
            "manual mic Next must reveal Settings"
        );
        assert!(
            matches!(jobs.try_recv(), Ok(Job(3, Action::PlaylistNext(action, false), _))
            if matches!(*action, Action::ApplyScene(ref wallpaper) if wallpaper == &mic))
        );
    }

    #[test]
    fn favorites_playlist_uses_local_and_bundled_sources_and_wraps() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(2);
        let library = PathBuf::from("/shaders");
        let local = library.join("Selected.glsl");
        let mut current = crate::scenes::tests::shader();
        let Engine::PaperToy {
            content: papertoy_profile_store::PaperToyContent::Glsl { shader_path, .. },
            ..
        } = &mut current.engine
        else {
            unreachable!()
        };
        *shader_path = local.display().to_string();
        let mut s = Settings {
            generation: 1,
            worker: Some(worker),
            library: library.clone(),
            playback: Playback::Running,
            saved_wallpaper: Some(current.clone().into()),
            ..Settings::default()
        };
        s.favorites
            .toggle(favorites::local(&local), |_| Ok(()))
            .unwrap();
        assert!(!s.playlist_next_enabled());
        s.favorites
            .toggle(favorites::community("DriftField"), |_| Ok(()))
            .unwrap();
        let community_origin = Path::new(PLAYLIST_COMMUNITY_ORIGIN).join("DriftField.glsl");
        assert!(s.playlist_next_enabled());
        assert!(!s.playlist_next(false));
        assert!(
            matches!(jobs.try_recv(), Ok(Job(2, Action::PlaylistNext(action, false), _))
            if matches!(*action, Action::Apply(ShaderSource::CommunityFavorite(ref path, source), ..)
                if *path == community_origin && !source.is_empty()))
        );
        s.status_kind = StatusKind::Notice;
        let Engine::PaperToy {
            content: papertoy_profile_store::PaperToyContent::Glsl { shader_path, .. },
            ..
        } = &mut current.engine
        else {
            unreachable!()
        };
        *shader_path = community_origin.display().to_string();
        s.saved_wallpaper = Some(current.into());
        assert!(!s.playlist_next(false));
        assert!(
            matches!(jobs.try_recv(), Ok(Job(3, Action::PlaylistNext(action, false), _))
            if matches!(*action, Action::Apply(ShaderSource::Favorite(ref path), ..) if *path == local))
        );
    }

    #[test]
    fn same_name_community_and_local_favorites_alternate_manually_and_on_the_timer() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(2);
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("DriftField.glsl");
        let local_source = "void mainImage(out vec4 c, in vec2 p) { c = vec4(0., 1., 1., 1.); }";
        std::fs::write(&local, local_source).unwrap();
        let bundled = crate::community::favorite_source("DriftField").unwrap();
        assert_ne!(bundled, local_source);
        let snapshot = |path: &Path, source: &str| {
            let mut profile = crate::scenes::tests::shader();
            let Engine::PaperToy { content, .. } = &mut profile.engine else {
                unreachable!()
            };
            *content = papertoy_profile_store::PaperToyContent::Glsl {
                shader_path: path.to_str().unwrap().into(),
                shader_source: source.into(),
            };
            WallpaperProfile::from(profile)
        };
        let mut s = Settings {
            worker: Some(worker),
            generation: 1,
            library: temp.path().into(),
            playback: Playback::Running,
            playlist_launcher: Some(Playlist {
                enabled: true,
                ..Playlist::default()
            }),
            saved_wallpaper: Some(snapshot(&local, local_source)),
            ..Settings::default()
        };
        s.favorites
            .toggle(favorites::local(&local), |_| Ok(()))
            .unwrap();
        s.favorites
            .toggle(favorites::community("DriftField"), |_| Ok(()))
            .unwrap();
        for automatic in [false, true] {
            for expect_community in [true, false, true, false] {
                assert!(s.playlist_next_enabled());
                if automatic {
                    s.sync_playlist_clock(Instant::now());
                    let deadline = s.playlist_deadline.get().unwrap();
                    s.playlist_tick(deadline, deadline);
                } else {
                    assert!(!s.playlist_next(false));
                }
                let Job(id, Action::PlaylistNext(action, timed), epoch) = jobs.try_recv().unwrap()
                else {
                    panic!("expected PlaylistNext")
                };
                assert_eq!(timed, automatic);
                let (origin, source) = match *action {
                    Action::Apply(ShaderSource::CommunityFavorite(origin, source), ..)
                        if expect_community =>
                    {
                        assert_eq!(origin.file_name(), local.file_name());
                        assert_ne!(origin, local);
                        assert_eq!(source, bundled);
                        (origin, source)
                    }
                    Action::Apply(ShaderSource::Favorite(origin), ..) if !expect_community => {
                        assert_eq!(origin, local);
                        (origin, local_source)
                    }
                    _ => panic!("did not alternate between Community and Local favorites"),
                };
                s.report(Report {
                    id,
                    quiet_epoch: epoch,
                    playlist: s.playlist_launcher,
                    wallpaper_profile: Some(snapshot(&origin, source)),
                    playback: Playback::Running,
                    ..Default::default()
                });
                // A saved snapshot, not a remembered button click, decides
                // which entry is current after a restart or playlist edit.
                s.playlist_cursor = None;
            }
        }
    }

    fn shortcut_runtime(s: Settings) -> rune::Runtime<Settings> {
        let mut rt = rune::App::new(rune::AppSpec::new(
            "RunePaper",
            (1150., 850.),
            Settings::default,
            view,
        ))
        .init(move || s)
        .on_key_capture(shortcut)
        .headless_runtime((1150., 850.), rune::Env::new(true, 1.));
        rt.frame(0.);
        rt
    }

    fn ctrl(rt: &mut rune::Runtime<Settings>, key: rune::Key) {
        rt.key(rune::KeyEvent {
            key,
            mods: rune::Mods {
                cmd: true,
                ctrl: true,
                ..Default::default()
            },
        });
        rt.frame(0.);
    }

    #[test]
    fn shortcuts_search_shuffle_and_close_folders_without_stealing_editing_keys() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(4);
        let mut s = Settings {
            worker: Some(worker),
            generation: 1,
            playback: Playback::Running,
            output: Some(DisplayTarget::All),
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/amber.glsl".into(), "/jade.glsl".into()],
            ..Default::default()
        }));
        let mut rt = shortcut_runtime(s);
        let initial = rt.state.selected().cloned();
        ctrl(&mut rt, rune::Key::Command('r'));
        assert_ne!(rt.state.selected().cloned(), initial);
        let shuffled = rt.state.selected().cloned();
        ctrl(&mut rt, rune::Key::Command('f'));
        assert!(rt.state.library_search.focused);
        rt.paste("glsl");
        rt.frame(0.);
        assert_eq!(rt.state.library_search.text, "glsl");
        ctrl(&mut rt, rune::Key::Command('r'));
        ctrl(&mut rt, rune::Key::Command('p'));
        ctrl(&mut rt, rune::Key::Enter);
        assert_eq!(rt.state.selected().cloned(), shuffled);
        assert!(jobs.try_recv().is_err());
        press(&mut rt, rune::Key::Escape);
        assert!(rt.state.library_search.text.is_empty());

        rt.update(|s, tx| {
            s.switch_workspace(Workspace::Community);
            tx.blur();
        });
        rt.frame(0.);
        ctrl(&mut rt, rune::Key::Command('f'));
        rt.paste("Cyber Rain");
        rt.frame(0.);
        assert!(
            rt.find("community-CyberRain").is_some() && rt.find("community-AnalogWaves").is_none()
        );
        press(&mut rt, rune::Key::Escape);
        assert!(rt.find("community-DriftField").is_some());
        rt.update(|_, tx| tx.blur());
        rt.frame(0.);
        ctrl(&mut rt, rune::Key::Command('r'));
        assert!(rt.state.community.preview().is_some());
        rt.update(|s, tx| {
            s.switch_workspace(Workspace::Local);
            manage_folders(s, tx);
        });
        rt.frame(0.);
        assert!(rt.state.folders.open);
        press(&mut rt, rune::Key::Escape);
        assert!(!rt.state.folders.open);

        click(&mut rt, "New Shader");
        rt.update(|_, tx| {
            tx.focus("shader-source", true);
            tx.scroll_into_view_in("details-scroll", "shader-source");
        });
        rt.frame(0.);
        assert!(rt.state.editor.source_focused());
        rt.paste("// preserved editor buffer");
        rt.frame(0.);
        assert!(rt.state.editor.dirty());
        ctrl(&mut rt, rune::Key::Command('f'));
        ctrl(&mut rt, rune::Key::Command('p'));
        ctrl(&mut rt, rune::Key::Command('r'));
        ctrl(&mut rt, rune::Key::Enter);
        assert!(!rt.state.library_search.focused);
        assert!(
            rt.state.editor.source_focused() && rt.state.editor.dirty() && jobs.try_recv().is_err()
        );
    }

    #[test]
    fn shortcuts_respect_apply_gates_and_match_playback_and_mashup_controls() {
        use papertoy_profile_store::{DropPreset, DropSettings};
        let (worker, jobs) = std::sync::mpsc::sync_channel(4);
        let mut s = Settings {
            worker: Some(worker),
            generation: 1,
            playback: Playback::Running,
            output: Some(DisplayTarget::All),
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/valid.glsl".into()],
            ..Default::default()
        }));
        let mut rt = shortcut_runtime(s);
        ctrl(&mut rt, rune::Key::Enter);
        assert!(matches!(jobs.try_recv(), Ok(Job(2, Action::Apply(..), 0))));
        rt.update(|s, _| {
            s.status_kind = StatusKind::Notice;
            s.quiet = Quiet::Unavailable;
        });
        rt.frame(0.);
        ctrl(&mut rt, rune::Key::Enter);
        assert!(jobs.try_recv().is_err());
        ctrl(&mut rt, rune::Key::Command('p'));
        assert!(matches!(jobs.try_recv(), Ok(Job(3, Action::Pause, 0))));
        rt.update(|s, _| {
            s.status_kind = StatusKind::Notice;
            s.quiet = Quiet::Off;
            s.playback = Playback::Paused;
            s.switch_page(Page::AppSettings);
        });
        rt.frame(0.);
        ctrl(&mut rt, rune::Key::Enter);
        assert!(jobs.try_recv().is_err());
        ctrl(&mut rt, rune::Key::Command('p'));
        assert!(matches!(jobs.try_recv(), Ok(Job(4, Action::Resume, 0))));

        let mashup = ConfirmedProfile {
            engine: Engine::Drop {
                settings: DropSettings {
                    preset: DropPreset::Mashup {
                        seed: 17,
                        dir: None,
                    },
                    ..Default::default()
                },
            },
            ..crate::scenes::tests::shader()
        };
        rt.update(move |s, _| {
            s.switch_page(Page::Wallpaper);
            s.drop_renderer = Some("/fixture/paperdrop".into());
            s.drop_draft = DropDraft::from_profile(mashup).unwrap();
            s.switch_workspace(Workspace::Drop);
        });
        rt.frame(0.);
        let before = rt.state.drop_draft.profile().unwrap();
        ctrl(&mut rt, rune::Key::Command('r'));
        assert_ne!(rt.state.drop_draft.profile().unwrap(), before);
        assert!(jobs.try_recv().is_err());
    }

    #[test]
    fn scenes_bar_saves_confirmed_snapshot_and_submits_only_the_presented_quiet_intent() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(4);
        let (scenes_worker, _saves) = favorites::save_channel();
        let profile: papertoy_profile_store::WallpaperProfile =
            crate::scenes::tests::shader().into();
        let mut rt = shortcut_runtime(Settings {
            worker: Some(worker),
            scenes_worker: Some(scenes_worker),
            generation: 1,
            saved_wallpaper: Some(profile.clone()),
            brightness: BrightnessDraft(rune::TextEdit::new("37")),
            ..Default::default()
        });
        click(&mut rt, "scenes-toggle");
        click(&mut rt, "scene-name");
        assert!(
            rt.state.scene_name.focused,
            "Scene name should accept pointer focus"
        );
        rt.paste("  Night Shift  ");
        rt.frame(0.);
        assert_eq!(rt.state.scene_name.text, "  Night Shift  ");
        click(&mut rt, "save-scene");
        assert!(
            rt.state.scenes_notice.is_empty(),
            "{}",
            rt.state.scenes_notice
        );
        let id = blake3::hash(b"night shift").to_hex();
        assert_eq!(
            rt.state.scenes.get("night shift").unwrap().wallpaper,
            profile
        );
        assert!(jobs.try_recv().is_err());
        rt.update(|s, _| s.quiet = Quiet::Unavailable);
        rt.frame(0.);
        click(&mut rt, &format!("scene-load:{id}"));
        assert!(jobs.try_recv().is_err());
        rt.update(|s, _| {
            s.quiet = Quiet::On;
            s.quiet_epoch = 7;
        });
        rt.frame(0.);
        click(&mut rt, &format!("scene-load:{id}"));
        assert!(
            matches!(jobs.try_recv(), Ok(Job(2, Action::ExitQuietThen(action), 7)) if matches!(action.as_ref(), Action::ApplyScene(p) if p == &profile))
        );
        click(&mut rt, &format!("scene-delete:{id}"));
        assert!(rt.state.scenes.get("night shift").is_none());
    }

    fn press(rt: &mut rune::Runtime<Settings>, key: rune::Key) {
        rt.key(rune::KeyEvent {
            key,
            mods: Default::default(),
        });
        rt.frame(0.);
    }

    fn click(rt: &mut rune::Runtime<Settings>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
    }

    fn settle_layout(rt: &mut rune::Runtime<Settings>) {
        for _ in 0..30 {
            rt.frame(0.02);
        }
    }

    #[test]
    fn updater_header_and_app_settings_follow_worker_state() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut rt = rune::Runtime::new(
            Settings {
                update_worker: Some(worker),
                ..Default::default()
            },
            view,
            (900., 800.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        click(&mut rt, "page:App Settings");
        assert!(rt.find("header-update").is_none() && rt.find("updates-card").is_none());
        rt.state.updater = Some("/external/runepaper-update".into());
        for state in [
            UpdateState::Idle,
            UpdateState::Checking,
            UpdateState::UpToDate,
            UpdateState::Error("Offline".into()),
        ] {
            rt.state.update_state = state;
            rt.invalidate();
            rt.frame(0.);
            assert!(rt.find("header-update").is_none() && rt.find("updates-card").is_some());
            assert!(rt.find("Install update").is_none());
            assert!(!rt.state.request_update(UpdateRequest::Install));
            assert!(jobs.try_recv().is_err());
        }
        click(&mut rt, "Check for updates");
        assert_eq!(rt.state.update_state, UpdateState::Checking);
        click(&mut rt, "Check for updates");
        assert!(matches!(jobs.try_recv(), Ok(UpdateRequest::Check)) && jobs.try_recv().is_err());
        rt.state.update_finished(
            UpdateRequest::Check,
            UpdateState::Available("runepaper, paperdrop".into()),
        );
        rt.invalidate();
        rt.frame(0.);
        assert!(rt.find("Install update").is_some());
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("Update available: runepaper, paperdrop")
        );
        click(&mut rt, "header-update");
        assert_eq!(rt.state.update_state, UpdateState::Updating);
        assert!(rt.find("Install update").is_none());
        click(&mut rt, "header-update");
        assert!(matches!(jobs.try_recv(), Ok(UpdateRequest::Install)) && jobs.try_recv().is_err());
        rt.state.update_finished(
            UpdateRequest::Install,
            UpdateState::RestartReady("new version".into()),
        );
        rt.invalidate();
        rt.frame(0.);
        assert!(rt.find("header-update").is_some() && rt.find("Restart RunePaper").is_some());
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("Restart RunePaper to apply update")
        );
        assert!(rt.find("Install update").is_none());
        // A helper can disappear after discovery; stay open with a check retry.
        click(&mut rt, "Restart RunePaper");
        assert!(
            rt.state
                .restart_notice
                .starts_with("Could not restart RunePaper:")
        );
        assert!(matches!(rt.state.update_state, UpdateState::Error(_)));
        assert!(rt.find("Check for updates").is_some() && rt.find("Install update").is_none());
    }

    fn restart_fixture(root: &std::path::Path, script: &str) -> Settings {
        Settings {
            updater: Some(updater::mock(root, script)),
            update_state: UpdateState::RestartReady(String::new()),
            page: Page::AppSettings,
            ..Default::default()
        }
    }

    #[test]
    fn queued_restart_waits_for_systemd_and_shows_restarting() {
        let root = tempfile::tempdir().unwrap();
        let mut s = restart_fixture(
            root.path(),
            r#"
import ctypes, sys
assert sys.argv[1:] == ['--restart-tray']
sig = ctypes.c_int(-1)
assert ctypes.CDLL(None).prctl(2, ctypes.byref(sig), 0, 0, 0) == 0 and sig.value == 0
print('RESTART_QUEUED')
"#,
        );
        assert!(
            !s.request_update_restart(),
            "systemd, not this callback, should stop the app"
        );
        assert_eq!(s.update_state, UpdateState::Restarting);
        let mut rt = rune::Runtime::new(s, view, (900., 800.), rune::Env::new(true, 1.));
        rt.frame(0.);
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("Restarting RunePaper…")
        );
        assert!(rt.find("Install update").is_none() && rt.find("Restart RunePaper").is_none());
        assert!(!rt.state.request_update_restart());
    }

    #[test]
    fn standalone_restart_requests_graceful_quit_after_success() {
        let root = tempfile::tempdir().unwrap();
        let mut s = restart_fixture(
            root.path(),
            "import sys\nassert sys.argv[1:] == ['--restart-tray']\nprint('Standalone')",
        );
        assert!(s.request_update_restart());
    }

    #[test]
    fn rejected_restart_stays_open_and_reports_error_even_with_a_queued_line() {
        let root = tempfile::tempdir().unwrap();
        let mut s = restart_fixture(
            root.path(),
            "import sys\nprint('RESTART_QUEUED')\nprint('service unavailable', file=sys.stderr)\nsys.exit(1)",
        );
        assert!(!s.request_update_restart());
        assert_eq!(
            s.update_state,
            UpdateState::Error(
                "Could not restart RunePaper: Updater failed: service unavailable".into()
            )
        );
    }

    #[test]
    fn manual_screensaver_cannot_queue_while_quiet_is_starting() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(worker),
            quiet_starting: true,
            ..Default::default()
        };
        assert_eq!(s.quiet, Quiet::Off);
        s.start_screensaver_now();
        assert!(jobs.try_recv().is_err());
        assert_eq!(
            s.manual_screensaver_notice,
            crate::screensaver::MANUAL_QUIET_NOTICE
        );
    }

    #[test]
    fn automatic_update_checks_respect_quiet_and_visibility_throttle() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            update_worker: Some(worker),
            ..Default::default()
        };
        assert!(!s.maybe_check_updates());
        s.updater = Some("/external/runepaper-update".into());
        for quiet in [Quiet::On, Quiet::Unavailable] {
            s.quiet = quiet;
            assert!(!s.maybe_check_updates());
        }
        assert!(jobs.try_recv().is_err());
        assert!(s.request_update(UpdateRequest::Check)); // explicit request in Quiet
        assert!(matches!(jobs.try_recv(), Ok(UpdateRequest::Check)));
        s.update_finished(UpdateRequest::Check, UpdateState::UpToDate);
        s.quiet = Quiet::Off;
        assert!(!s.maybe_check_updates());
        s.last_update_check = Some(Instant::now() - Duration::from_secs(1801));
        s.quiet_starting = true;
        assert!(!s.maybe_check_updates());
        s.quiet_starting = false;
        assert!(s.maybe_check_updates());
        assert!(!s.maybe_check_updates());
        assert!(matches!(jobs.try_recv(), Ok(UpdateRequest::Check)) && jobs.try_recv().is_err());
    }

    #[test]
    fn restart_actions_refuse_unsaved_shader_edits() {
        let mut rt = rune::Runtime::new(
            Settings {
                updater: Some("/does-not-exist/runepaper-update".into()),
                update_state: UpdateState::RestartReady(String::new()),
                window_open: true,
                ..Default::default()
            },
            view,
            (900., 800.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        click(&mut rt, "New Shader");
        rt.paste("// unsaved");
        rt.frame(0.);
        assert!(rt.state.editor.dirty());
        click(&mut rt, "header-update");
        assert!(rt.find("restart-update-notice").is_some());
        assert!(rt.state.restart_notice.contains("unsaved shader edits"));
        click(&mut rt, "page:App Settings");
        click(&mut rt, "Restart RunePaper");
        assert!(
            rt.state.editor.dirty() && rt.state.restart_notice.contains("unsaved shader edits")
        );
    }

    #[test]
    fn top_level_navigation_preserves_wallpaper_draft_and_shows_engine_discovery() {
        let s = Settings {
            pipes_renderer: Some("/external/paperpipes".into()),
            window_open: true,
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(s, view, (900., 700.), rune::Env::new(true, 1.));
        rt.frame(0.);
        click(&mut rt, "page:App Settings");
        assert!(rt.find("quiet-mode").is_some());
        assert!(rt.find("screensaver-toggle").is_some());
        assert!(rt.find("shader-preview").is_none() && rt.find("Apply wallpaper").is_none());
        click(&mut rt, "page:Experimental");
        assert_eq!(rt.state.page, Page::Experimental);
        assert!(rt.find("engine-path:paperpipes").is_some());
        assert!(rt.find("engine-hint:paperdrop").is_some());
        assert!(rt.find("Open MilkDrop").is_none());
        click(&mut rt, "Open 3D Pipes");
        assert_eq!(
            (rt.state.page, rt.state.workspace),
            (Page::Wallpaper, Workspace::Pipes)
        );
        click(&mut rt, "page:App Settings");
        click(&mut rt, "page:Wallpaper");
        assert_eq!(rt.state.workspace, Workspace::Pipes);
        assert!(rt.find("pipes-native").is_some());
    }

    #[test]
    fn screensaver_actions_name_the_local_target_from_other_workspaces() {
        for workspace in [Workspace::Community, Workspace::Pipes, Workspace::Drop] {
            let path = PathBuf::from("/library/Mixed Case - shader 02.glsl");
            let s = Settings {
                workspace,
                draft: Some(path.clone()),
                listing: Arc::new(Listing {
                    files: vec![path],
                    ..Default::default()
                }),
                window_open: true,
                ..Default::default()
            };
            let mut rt = rune::Runtime::new(s, view, (900., 1200.), rune::Env::new(true, 1.));
            rt.frame(0.);
            click(&mut rt, "page:App Settings");
            assert_eq!(rt.state.workspace, workspace);
            assert!(rt.find("screensaver-local-target").is_some());
            assert!(rt.accessibility_tree().nodes.iter().any(|(_, node)| {
                node.value() == Some("Selected Local shader: Mixed Case - shader 02.glsl")
            }));
            rt.update(|s, _| s.listing = Arc::new(Listing::default()));
            rt.frame(0.);
            assert!(rt.accessibility_tree().nodes.iter().any(|(_, node)| {
                node.value() == Some("No Local shader selected. Choose one in Wallpaper → Local.")
            }));
            for label in [
                "Use current shader as screensaver",
                "Export lock-screen still",
            ] {
                assert!(
                    rt.accessibility_tree()
                        .nodes
                        .iter()
                        .any(|(_, node)| { node.label() == Some(label) && node.is_disabled() })
                );
            }
        }
    }

    #[test]
    fn quiet_banner_and_toolbar_send_only_the_explicit_resume_override() {
        for (control, playback, override_quiet) in [
            ("quiet-banner-off", Playback::Paused, false),
            ("quiet-banner-resume", Playback::Paused, true),
            ("quiet-banner-resume", Playback::Idle, true),
            ("playback", Playback::Paused, true),
        ] {
            let (worker, jobs) = std::sync::mpsc::sync_channel(2);
            let s = Settings {
                worker: Some(worker),
                generation: 7,
                quiet_epoch: 3,
                quiet: Quiet::On,
                playback,
                has_saved_wallpaper: true,
                ..Default::default()
            };
            let mut rt = rune::Runtime::new(s, view, (880., 680.), rune::Env::new(true, 1.));
            rt.frame(0.);
            assert!(rt.find("quiet-banner").is_some());
            rt.state.send(Action::Resume);
            assert!(jobs.try_recv().is_err());
            click(&mut rt, control);
            let Job(8, action, 3) = jobs.try_recv().unwrap() else {
                panic!("wrong request")
            };
            assert!(if override_quiet {
                matches!(action, Action::ResumeFromQuiet)
            } else {
                matches!(action, Action::SetQuiet(false))
            });
            rt.update(|s, _| {
                s.report(Report {
                    id: 8,
                    playback: Playback::Paused,
                    quiet: Quiet::Unavailable,
                    has_saved_wallpaper: true,
                    quiet_epoch: 4,
                    ..Default::default()
                })
            });
            rt.frame(0.);
            assert!(rt.find("quiet-banner").is_some());
            assert!(
                rt.find("quiet-banner-off").is_none() && rt.find("quiet-banner-resume").is_none()
            );
            click(&mut rt, "playback");
            assert!(jobs.try_recv().is_err());
        }
    }

    #[test]
    fn live_meter_visibility_and_opt_in_are_shared_across_pages() {
        let s = Settings {
            window_open: true,
            meter_window_visible: true,
            supports_wallpaper_audio: true,
            playback: Playback::Running,
            running_audio: Some(AudioMode::SystemPlayback),
            meter_renderer: Some(2),
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(s, view, (1200., 900.), rune::Env::new(true, 1.));
        rt.frame(0.);
        click(&mut rt, "page:Experimental");
        assert!(rt.find("live-meter-bars").is_none());
        click(&mut rt, "live-desktop-meter-toggle");
        settle_layout(&mut rt);
        assert!(
            rt.state.live_meter_opt_in && rt.state.meter_panel_visible,
            "page {:?}, opted in {}, geometry visible {}, viewport {:?}, bars {:?}",
            rt.state.page,
            rt.state.live_meter_opt_in,
            rt.state.meter_panel_visible,
            rt.state.meter_geometry.viewport.get(),
            rt.state.meter_geometry.bars.get(),
        );
        click(&mut rt, "page:App Settings");
        assert!(rt.state.live_meter_opt_in && !rt.state.meter_panel_visible);
        click(&mut rt, "page:Wallpaper");
        settle_layout(&mut rt);
        assert!(rt.state.meter_panel_visible && rt.find("live-meter-bars").is_some());
        click(&mut rt, "live-desktop-meter-toggle");
        click(&mut rt, "page:Experimental");
        assert!(!rt.state.live_meter_opt_in && !rt.state.meter_panel_visible);
        assert!(rt.find("live-meter-bars").is_none());
    }

    #[test]
    fn wide_default_workspace_exposes_displays_and_audio_without_scrolling() {
        let s = Settings {
            output: Some(DisplayTarget::Named("HEADLESS-1".into())),
            outputs: vec!["HEADLESS-1".into(), "HEADLESS-2".into()],
            supports_wallpaper_audio: true,
            preview_enabled: true,
            window_open: true,
            preview_notice: "Starting silent live preview…".into(),
            status: "Idle. Choose a shader and apply.".into(),
            ..Default::default()
        };
        // Leave room for the window decorations in the 900×650 Sway fixture.
        let mut rt = rune::Runtime::new(s, view, (900., 610.), rune::Env::new(true, 1.));
        rt.frame(0.);
        assert!(rt.find("library-search").unwrap().0 < rt.find("shader-preview").unwrap().0);
        click(&mut rt, "display-policy:all");
        assert_eq!(rt.state.output, Some(DisplayTarget::All));
        click(&mut rt, "display-choice:HEADLESS-2");
        assert_eq!(
            rt.state.output,
            Some(DisplayTarget::Named("HEADLESS-2".into()))
        );
        click(&mut rt, "audio-choice:System playback");
        assert_eq!(rt.state.audio, AudioMode::SystemPlayback);
        assert!(rt.find("shader-source").is_none());
        assert!(rt.find("screensaver-now").is_none());
        assert!(rt.find("quiet-mode").is_none());
    }

    #[test]
    fn compact_workspace_keeps_footer_reachable_with_a_microphone_banner() {
        let s = Settings {
            supports_wallpaper_audio: true,
            microphone_prompt: Some((7, AudioMode::Microphone, "music on DP-1".into())),
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(s, view, (540., 350.), rune::Env::new(true, 1.));
        rt.frame(0.);
        for key in [
            "Cancel",
            "confirm-microphone:7",
            "library-search",
            "renderer-status",
            "Hide settings",
            "Quit Papertoy Desktop",
        ] {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            assert!(x > 0. && x < 540. && y > 0. && y < 350., "{key}: {x}, {y}");
        }
        assert!(rt.find("shader-preview").unwrap().1 > rt.find("library-search").unwrap().1);
    }

    #[test]
    fn library_search_filters_live_by_label_and_filename_and_can_clear() {
        let a = PathBuf::from("/a/raw.GLSL");
        let b = PathBuf::from("/b/other.glsl");
        let mut s = Settings::default();
        s.refresh(Arc::new(Listing {
            files: vec![a.clone(), b.clone()],
            labels: [(a.clone(), "Northern Lights".into())].into(),
            ..Default::default()
        }));
        let mut rt = rune::Runtime::new(s, view, (900., 650.), rune::Env::new(true, 1.));
        rt.frame(0.);
        assert!(rt.find("shader-source").is_none());
        click(&mut rt, "library-search");
        rt.paste("nORTHERN");
        rt.frame(0.);
        assert!(rt.find(a.to_str().unwrap()).is_some());
        assert!(rt.find(b.to_str().unwrap()).is_none());
        click(&mut rt, "clear-library-search");
        assert!(rt.find(b.to_str().unwrap()).is_some());
        rt.paste("RAW.glsl");
        rt.frame(0.);
        assert!(rt.find(a.to_str().unwrap()).is_some());
        assert!(rt.find(b.to_str().unwrap()).is_none());
        click(&mut rt, "clear-library-search");
        rt.paste("absent");
        rt.frame(0.);
        assert!(rt.find(a.to_str().unwrap()).is_none());
        assert!(rt.find(b.to_str().unwrap()).is_none());
        assert!(rt.find("library-search-empty").is_some());
        click(&mut rt, "clear-library-search");
        assert!(rt.find("library-search-empty").is_none());
        click(&mut rt, b.to_str().unwrap());
        assert_eq!(rt.state.draft, Some(b));
        assert!(!rt.state.editor.open);
        assert!(rt.find("unsaved-edits-banner").is_none());
    }

    #[test]
    fn search_folds_metadata_across_fields_and_distinguishes_local_graphs() {
        assert!(Search::new("GRÜN Atmospheric").matches(["grün", "Atmospheric sky"]));
        assert!(!Search::new("GRÜN Water").matches(["grün", "Atmospheric sky"]));
        let mut s = Settings::default();
        let glsl = PathBuf::from("/tmp/a.glsl");
        let graph = PathBuf::from("/tmp/b.ptbundle");
        s.listing = Arc::new(Listing {
            files: vec![glsl.clone(), graph.clone()],
            metadata: BTreeMap::from([
                (glsl.clone(), vec!["Stone Garden".into()]),
                (
                    graph.clone(),
                    vec![
                        "Stone Garden".into(),
                        "multi-buffer feedback".into(),
                        "Author Name".into(),
                    ],
                ),
            ]),
            ..Default::default()
        });
        s.library_search = rune::TextEdit::new("stone name multi-buffer");
        assert_eq!(visible_local(&s).collect::<Vec<_>>(), [&graph]);
        s.library_search = rune::TextEdit::new("garden single-pass");
        assert_eq!(visible_local(&s).collect::<Vec<_>>(), [&glsl]);
        s.pipes_search = rune::TextEdit::new("rose pine");
        s.workspace = Workspace::Pipes;
        let mut rt = rune::Runtime::new(s, view, (940., 780.), rune::Env::new(true, 1.));
        rt.frame(0.);
        assert!(rt.find("pipes-theme:Rose Pine").is_some());
        assert!(rt.find("pipes-theme:Classic").is_none());
        assert_eq!(rt.state.pipes.theme, PipesTheme::Classic);
    }

    #[test]
    fn native_window_drop_dispatches_once_and_feedback_ignores_open_editors() {
        let (validator, pending) = std::sync::mpsc::sync_channel(1);
        let s = Settings {
            validator: Some(validator),
            window_open: true,
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(s, view, (900., 650.), rune::Env::new(true, 1.));
        rt.frame(0.);
        let dropped = PathBuf::from("/tmp/example.frag");
        rt.drop_files(vec![dropped.clone()], Some((455., 280.)));
        rt.frame(0.);
        assert!(rt.state.file_drop_pending);
        assert!(matches!(pending.try_recv(), Ok(Request::FileDrop(work)) if work.path == dropped));
        rt.update(|s, tx| s.finish_file_drop(tx, Err("Fixture invalid".into())));
        assert_eq!(rt.state.file_drop_notice, "Fixture invalid");
        rt.update(|s, tx| {
            s.workspace = Workspace::LocalGlsl;
            s.file_dropped(&[dropped], tx);
        });
        assert!(pending.try_recv().is_err());
        assert!(
            rt.state
                .file_drop_notice
                .contains("Close the current editor")
        );
    }

    #[test]
    fn local_favorites_intersect_search_and_shuffle_previews_without_applying() {
        let tmp = tempfile::tempdir().unwrap();
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let a = PathBuf::from("/a/first.glsl");
        let b = PathBuf::from("/b/second.glsl");
        let c = PathBuf::from("/c/third.glsl");
        let (live, _) = crate::live_preview::Control::channel();
        let mut s = Settings {
            profile_dir: tmp.path().join("profile"),
            window_open: true,
            live_preview: Some(live),
            worker: Some(worker),
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec![a.clone(), b.clone(), c.clone()],
            ..Default::default()
        }));
        let mut rt = rune::Runtime::new(s, view, (900., 650.), rune::Env::new(true, 1.));
        rt.frame(0.);
        for path in [&a, &b] {
            click(&mut rt, path.to_str().unwrap());
            click(&mut rt, "local-star");
        }
        click(&mut rt, "local-favorites");
        assert_eq!(visible_local(&rt.state).collect::<Vec<_>>(), [&a, &b]);
        click(&mut rt, "local-shuffle");
        assert_eq!(rt.state.selected(), Some(&a));
        assert_eq!(
            rt.state.live_generation.as_ref().unwrap().document,
            Document::Library(a.clone())
        );
        click(&mut rt, "local-shuffle");
        assert_eq!(rt.state.selected(), Some(&b));
        click(&mut rt, "local-star");
        assert_eq!(visible_local(&rt.state).collect::<Vec<_>>(), [&a]);
        click(&mut rt, "library-search");
        rt.paste("third");
        rt.frame(0.);
        assert!(visible_local(&rt.state).next().is_none());
        click(&mut rt, "local-favorites");
        assert_eq!(visible_local(&rt.state).collect::<Vec<_>>(), [&c]);
        click(&mut rt, "local-shuffle");
        assert_eq!(rt.state.selected(), Some(&c));
        assert!(jobs.try_recv().is_err() && !rt.state.profile_dir.join("launcher.toml").exists());
    }

    #[test]
    fn pipes_published_fields_round_trip_and_validate_for_wallpaper_and_preview() {
        let mut draft = PipesDraft::default();
        draft.joints = PipesJoints::Gear;
        draft.theme = PipesTheme::Catppuccin;
        draft.pulse = rune::TextEdit::new("1.6");
        draft.camera = PipesCamera::Drift;
        draft.glow = true;
        draft.camera_speed = rune::TextEdit::new("2.5");
        draft.radius = rune::TextEdit::new("0.75");
        let profile = draft.profile().unwrap();
        assert_eq!(
            PipesDraft::from_profile(&profile)
                .unwrap()
                .profile()
                .unwrap(),
            profile
        );
        assert_eq!(draft.engine_for(false).unwrap(), profile.engine);
        draft.pulse = rune::TextEdit::new("2.01");
        assert!(draft.engine_for(false).unwrap_err().contains("pulse"));
        draft.pulse = rune::TextEdit::new("0");
        draft.radius = rune::TextEdit::new("NaN");
        assert!(draft.engine_for(false).unwrap_err().contains("pipe radius"));
        draft.radius = Default::default();
        draft.camera_speed = rune::TextEdit::new("4.01");
        assert!(draft.profile().unwrap_err().contains("camera speed"));
    }

    #[test]
    fn pipes_drafts_restore_themes_and_optional_motion() {
        for theme in [
            PipesTheme::Classic,
            PipesTheme::Jade,
            PipesTheme::Everforest,
            PipesTheme::Cyber,
            PipesTheme::Copper,
            PipesTheme::Mono,
        ] {
            for (speed, pipe_count) in [(None, None), (Some(2.5.try_into().unwrap()), Some(7))] {
                let profile = ConfirmedProfile {
                    engine: Engine::Pipes {
                        theme,
                        joints: PipesJoints::Mixed,
                        seed: Some(7),
                        speed,
                        pipe_count,
                        camera: Default::default(),
                        finish: Default::default(),
                        wireframe: false,
                        glow: false,
                        pulse: Default::default(),
                        camera_speed: papertoy_profile_store::DropNumber::one(),
                        radius: papertoy_profile_store::DropNumber::one(),
                        audio: Default::default(),
                        audio_app: None,
                        beat_clock: Default::default(),
                    },
                    ..crate::pipes::fixture()
                };
                let draft = PipesDraft::from_profile(&profile).unwrap();
                assert_eq!(draft.profile().unwrap(), profile);
                let args = crate::pipes::args(&profile).unwrap();
                assert_eq!(
                    args.windows(2).any(|a| a == ["--speed", "2.5"]),
                    speed.is_some()
                );
                assert_eq!(
                    args.windows(2).any(|a| a == ["--pipe-count", "7"]),
                    pipe_count.is_some()
                );
            }
        }
    }

    #[test]
    fn native_preview_fallback_cancels_on_edit_hide_pause_and_quiet() {
        for workspace in [Workspace::Pipes, Workspace::Drop] {
            let (control, _) = crate::live_preview::Control::channel();
            let (validator, incoming) = std::sync::mpsc::sync_channel(2);
            let (worker, jobs) = std::sync::mpsc::sync_channel(1);
            let mut s = Settings {
                workspace,
                live_preview: Some(control),
                pipes_renderer: Some("/pipes".into()),
                drop_renderer: Some("/drop".into()),
                window_open: true,
                validator: Some(validator),
                worker: Some(worker),
                playback: Playback::Running,
                ..Default::default()
            };
            s.sync_live_preview();
            let original = s.live_generation.clone().unwrap();
            assert!(original.document.is_native() && incoming.try_recv().is_err());
            s.live_frame(original.clone(), Err("Unsupported CLI".into()));
            let Request::Preview(still) = incoming.try_recv().unwrap() else {
                panic!("No still fallback")
            };
            assert_eq!(still.document, original.document);
            s.set_native_preview_visible(false);
            assert!(s.live_generation.is_none() && still.cancelled());
            assert!(!s.live_frame(original, Err("late error".into())));
            s.preview_finished(still, Err("late still".into()));
            s.set_native_preview_visible(true);
            let newer = s.live_generation.clone().unwrap();
            s.send(Action::Pause);
            assert!(matches!(jobs.try_recv(), Ok(Job(_, Action::Pause, _))));
            assert!(s.live_generation.is_none());
            s.sync_live_preview();
            assert!(s.live_generation.is_none());
            assert!(!s.live_frame(newer, Err("late error".into())));
            s.native_preview_pausing = false;
            s.quiet = Quiet::On;
            s.sync_live_preview();
            assert!(s.live_generation.is_none() && incoming.try_recv().is_err());
        }
    }

    #[test]
    fn enabling_audio_defaults_to_pulse_zoom_but_respects_explicit_recipes_and_responses() {
        let mut rt = rune::Runtime::new(
            Settings::default(),
            |s, _| audio_controls(s, crate::appearance::kit(true, false)),
            (800., 600.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        click(&mut rt, "audio-choice:System playback");
        assert_eq!(rt.state.recipe, AudioRecipe::PulseZoom);
        click(&mut rt, "recipe-choice:Shader only");
        click(&mut rt, "audio-choice:Microphone");
        assert_eq!(rt.state.recipe, AudioRecipe::ShaderOnly);
        click(&mut rt, "recipe-choice:Soft Glow");
        click(&mut rt, "audio-choice:System + Microphone");
        assert_eq!(rt.state.recipe, AudioRecipe::SoftGlow);
        click(&mut rt, "audio-choice:Off");
        assert_eq!(rt.state.recipe, AudioRecipe::ShaderOnly);
        for controls in [
            papertoy_profile_store::AudioControls {
                time_reactive: true,
                ..Default::default()
            },
            papertoy_profile_store::AudioControls {
                visual_reactive: true,
                ..Default::default()
            },
            papertoy_profile_store::AudioControls {
                bind_audio_channel0: true,
                ..Default::default()
            },
        ] {
            let mut s = Settings {
                audio_draft: controls.into(),
                ..Default::default()
            };
            s.set_audio_mode(AudioMode::SystemPlayback);
            assert_eq!(s.recipe, AudioRecipe::ShaderOnly);
        }
    }
    #[test]
    fn pipes_workspace_is_optional_and_selects_silent_preview_and_typed_settings() {
        let mut baseline = rune::Runtime::new(
            Settings::default(),
            view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        baseline.frame(0.);
        assert!(baseline.find("pipes-native").is_none());
        assert!(baseline.find("library-search").is_some());
        baseline.state.switch_workspace(Workspace::Pipes);
        assert_eq!(baseline.state.workspace, Workspace::Local);

        let (worker, jobs) = std::sync::mpsc::sync_channel(2);
        let (validator, previews) = std::sync::mpsc::sync_channel(1);
        let s = Settings {
            pipes_renderer: Some("/external/paperpipes".into()),
            generation: 1,
            worker: Some(worker),
            validator: Some(validator),
            window_open: true,
            outputs: vec!["DP-1".into()],
            supports_wallpaper_audio: true,
            output: Some(DisplayTarget::All),
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(s, view, (900., 650.), rune::Env::new(true, 1.));
        rt.frame(0.);
        click(&mut rt, "pipes-native");
        let Request::Preview(initial) = previews.try_recv().unwrap() else {
            panic!("expected still request")
        };
        assert!(
            matches!(&initial.document, Document::Pipes(bin, _) if bin == &PathBuf::from("/external/paperpipes"))
        );
        for label in [
            "Local",
            "Community",
            "Shadertoy",
            "Classic",
            "Jade",
            "Mixed",
        ] {
            assert!(
                rt.accessibility_tree()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label)),
                "missing {label}"
            );
        }
        for key in [
            "Code Editor",
            "Shader & Audio",
            "Brightness",
            "display-quality:Native",
            "Live preview",
        ] {
            assert!(rt.find(key).is_none(), "unexpected {key}");
        }
        for label in ["Jade", "Mixed"] {
            let tree = rt.accessibility_tree();
            let bounds = tree
                .nodes
                .iter()
                .find_map(|(_, n)| (n.label() == Some(label)).then(|| n.bounds()).flatten())
                .unwrap();
            let (x, y) = (
                (bounds.x0 + bounds.x1) as f32 / 2.,
                (bounds.y0 + bounds.y1) as f32 / 2.,
            );
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
        }
        rt.update(|_, tx| tx.scroll_into_view_in("native-library-scroll", "pipes-seed"));
        rt.frame(0.);
        click(&mut rt, "pipes-seed");
        rt.paste(&u64::MAX.to_string());
        rt.frame(0.);
        assert!(initial.cancelled());
        rt.state.preview_finished(initial, Err("stale".into()));
        let Request::Preview(latest) = previews.try_recv().unwrap() else {
            panic!("expected still request")
        };
        assert_eq!(
            latest.document,
            Document::Pipes(
                "/external/paperpipes".into(),
                crate::pipes::fixture().engine
            )
        );
        click(&mut rt, "pipes-fps-cap");
        rt.paste("360");
        rt.frame(0.);
        click(&mut rt, "display-choice:DP-1");
        rt.update(|s, _| {
            s.playback = Playback::Paused;
            s.edit_preference(Preference::Brightness);
        });
        rt.frame(0.);
        click(&mut rt, "Apply wallpaper");
        let Job(2, Action::ApplyPipes(p), 0) = jobs.try_recv().unwrap() else {
            panic!("expected Pipes Apply from Paused")
        };
        assert_eq!(p.engine, crate::pipes::fixture().engine);
        assert_eq!(p.render.fps_cap, Some(360));
        assert_eq!(p.selected_output, DisplayTarget::Named("DP-1".into()));
        assert!(p.render.resolution.is_none() && p.overrides.is_empty());
        assert_eq!(
            rt.state.output,
            Some(DisplayTarget::All),
            "Pipes must not change GLSL settings"
        );
        rt.state.report(Report {
            id: 2,
            confirmed_apply: Some(2),
            saved_pipes: true,
            ..Default::default()
        });
        assert!(
            rt.state.preference_edited(Preference::Brightness),
            "Pipes must not mark unsaved GLSL preferences as confirmed"
        );
    }

    #[test]
    fn milkdrop_source_preview_and_mic_prompt_keep_existing_playback() {
        let mut baseline = rune::Runtime::new(
            Settings::default(),
            view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        baseline.frame(0.);
        assert!(baseline.find("drop-native").is_none());
        baseline.state.switch_workspace(Workspace::Drop);
        assert_eq!(baseline.state.workspace, Workspace::Local);

        let (worker, jobs) = std::sync::mpsc::sync_channel(2);
        let (validator, previews) = std::sync::mpsc::sync_channel(1);
        let mut rt = rune::Runtime::new(
            Settings {
                drop_renderer: Some("/external/paperdrop".into()),
                pipes_renderer: Some("/external/paperpipes".into()),
                // Settings has already loaded the initial saved revision.
                generation: 1,
                window_open: true,
                worker: Some(worker),
                validator: Some(validator),
                playback: Playback::Running,
                ..Default::default()
            },
            view,
            (900., 650.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        click(&mut rt, "drop-native");
        let Request::Preview(still) = previews.try_recv().unwrap() else {
            panic!("expected still preview")
        };
        click(&mut rt, "drop-audio-2");
        assert_eq!(rt.state.drop_draft.audio(), AudioMode::Microphone);
        assert!(!still.cancelled());
        assert!(
            matches!(&still.document, Document::Drop(_, Engine::Drop { settings }) if settings.audio == AudioMode::Off)
        );
        click(&mut rt, "Apply wallpaper");
        let Job(2, Action::ApplyDrop(profile), 0) = jobs.try_recv().unwrap() else {
            panic!("expected MilkDrop Apply")
        };
        assert!(
            matches!(profile.engine, Engine::Drop { settings } if settings.audio == AudioMode::Microphone)
        );
        rt.update(|s, _| {
            s.report(Report {
                id: 2,
                playback: Playback::Running,
                microphone_prompt: Some((
                    2,
                    AudioMode::Microphone,
                    "MilkDrop on All Displays".into(),
                )),
                ..Default::default()
            })
        });
        rt.frame(0.);
        assert!(
            rt.find("microphone-banner").is_some() && rt.find("confirm-microphone:2").is_some()
        );
        assert!(rt.find("shader-preview").is_some() && rt.find("pipes-native").is_some());
        assert_eq!(rt.state.playback, Playback::Running);
        click(&mut rt, "pipes-native");
        assert!(matches!(
            jobs.try_recv().unwrap(),
            Job(3, Action::CancelMicrophone, _)
        ));
        assert!(rt.find("microphone-banner").is_none());
    }

    #[test]
    fn restored_pipes_draft_never_overwrites_pipes_edits_or_appears_without_binary() {
        let mut s = Settings {
            generation: 1,
            ..Default::default()
        };
        let report = || Report {
            id: 1,
            restored_pipes: Some(crate::pipes::fixture()),
            ..Default::default()
        };
        s.report(report());
        assert_eq!(s.workspace, Workspace::Local);
        s.pipes_renderer = Some("/external/paperpipes".into());
        s.report(report());
        assert_eq!(s.workspace, Workspace::Pipes);
        assert_eq!(s.pipes.profile().unwrap(), crate::pipes::fixture());
        s.pipes.seed = rune::TextEdit::new("7");
        s.pipes.touched = true;
        s.switch_workspace(Workspace::Local);
        s.report(report());
        assert_eq!(s.workspace, Workspace::Local);
        assert_eq!(s.pipes.seed.text, "7");
    }

    #[test]
    fn microphone_stop_is_in_every_workspace_accessibility_tree() {
        for (folders, workspace) in [
            (false, Workspace::Local),
            (true, Workspace::Local),
            (false, Workspace::Community),
            (false, Workspace::Shadertoy),
            (false, Workspace::Import),
            (false, Workspace::Pipes),
        ] {
            let mut s = Settings {
                workspace,
                pipes_renderer: (workspace == Workspace::Pipes)
                    .then(|| "/external/paperpipes".into()),
                playback: Playback::Running,
                running_audio: Some(AudioMode::SystemAndMicrophone),
                ..Default::default()
            };
            s.folders.open = folders;
            let mut rt = rune::Runtime::new(s, view, (900., 650.), rune::Env::new(true, 1.));
            rt.frame(0.);
            assert!(rt.find("playback").is_some());
            assert!(rt.find("renderer-status").is_some());
            assert_eq!(
                rt.find("Apply wallpaper").is_none(),
                folders || !matches!(workspace, Workspace::Local | Workspace::Pipes)
            );
            assert!(rt.accessibility_tree().nodes.iter().any(|(_, n)| n.label()
                == Some(
                    "System + Microphone capture requested. Stop microphone & pause wallpaper"
                )));
        }
    }
    #[test]
    fn delayed_microphone_prompt_is_cancelled_on_audio_or_same_stem_shader_edit() {
        for (audio, shader) in [(true, false), (false, true), (true, true)] {
            let (worker, jobs) = std::sync::mpsc::sync_channel(2);
            let mut s = Settings {
                worker: Some(worker),
                audio: AudioMode::Microphone,
                ..Default::default()
            };
            s.choose_shader("/one/music.glsl".into());
            s.send(Action::Apply(
                ShaderSource::Library("/one/music.glsl".into()),
                DisplayTarget::All,
                Default::default(),
                AudioMode::Microphone,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                Default::default(),
                None,
                100,
            ));
            let Job(id, _, _) = jobs.recv().unwrap();
            if audio {
                s.edit_preference(Preference::Audio);
                s.audio = AudioMode::Off;
            }
            if shader {
                s.choose_shader("/two/music.glsl".into());
            }
            s.report(Report {
                id,
                microphone_prompt: Some((
                    id,
                    AudioMode::Microphone,
                    "/one/music.glsl on DP-1".into(),
                )),
                ..Default::default()
            });
            assert!(s.microphone_prompt.is_none());
            assert!(matches!(
                jobs.try_recv(),
                Ok(Job(_, Action::CancelMicrophone, _))
            ));
            s.report(Report {
                id: s.generation,
                ..Default::default()
            });
            s.send(Action::ConfirmMicrophone(id));
            assert!(jobs.try_recv().is_err());
        }
    }
    #[test]
    fn microphone_prompt_requires_a_distinct_keyboard_action() {
        use rune::{Env, Key, Runtime};
        for target in ["playback", "Cancel", "confirm-microphone:7"] {
            let (worker, jobs) = std::sync::mpsc::sync_channel(1);
            let s = Settings {
                worker: Some(worker),
                generation: 7,
                playback: Playback::Running,
                running_audio: Some(AudioMode::Microphone),
                microphone_prompt: Some((7, AudioMode::Microphone, "music on DP-1".into())),
                ..Default::default()
            };
            let mut rt = Runtime::new(s, view, (760., 600.), Env::new(true, 1.));
            rt.frame(0.);
            for key in [
                "settings",
                "microphone-banner",
                "playback",
                "library-search",
                "renderer-status",
            ] {
                assert!(rt.find(key).is_some(), "missing {key}");
            }
            assert!(rt.find("Apply wallpaper").is_none());
            press(&mut rt, Key::Enter);
            assert!(
                jobs.try_recv().is_err(),
                "unfocused Return must not confirm"
            );
            assert!(rt.state.microphone_prompt.is_some());
            for tab in ["page:Wallpaper", "page:App Settings", "page:Experimental"] {
                press(&mut rt, Key::Tab);
                assert_eq!(rt.presented_focus_key(), Some(tab));
            }
            press(&mut rt, Key::Tab);
            assert_eq!(rt.presented_focus_key(), Some("playback"));
            if target != "playback" {
                press(&mut rt, Key::Tab);
                assert_eq!(rt.presented_focus_key(), Some("Cancel"));
                if target == "confirm-microphone:7" {
                    press(&mut rt, Key::Tab);
                }
            }
            assert_eq!(rt.presented_focus_key(), Some(target));
            assert!(jobs.try_recv().is_err());
            press(&mut rt, Key::Enter);
            let Job(8, action, 0) = jobs.try_recv().unwrap() else {
                panic!()
            };
            assert!(match action {
                Action::ConfirmMicrophone(7) => target == "confirm-microphone:7",
                Action::CancelMicrophone => target == "Cancel",
                Action::Pause => target == "playback",
                _ => false,
            });
            assert!(rt.state.microphone_prompt.is_none());
        }
    }
    #[test]
    fn microphone_defaults_keep_response_and_recipe_choices() {
        for mode in [AudioMode::Microphone, AudioMode::SystemAndMicrophone] {
            let s = Settings {
                audio: mode,
                ..Default::default()
            };
            let mut rt = rune::Runtime::new(
                s,
                |s, _| audio_controls(s, crate::appearance::kit(true, false)),
                (800., 700.),
                rune::Env::new(true, 1.),
            );
            rt.frame(0.);
            for key in [
                "audio-choice:Off",
                "audio-choice:System playback",
                "audio-choice:Microphone",
                "audio-choice:System + Microphone",
                "recipe-choice:Shader only",
                "recipe-choice:Soft Glow",
                "audio-Time response:On",
                "audio-Visual response:On",
            ] {
                assert!(rt.find(key).is_some(), "{key}");
            }
        }
    }
    #[test]
    fn tray_follows_running_microphone_not_draft_or_previous_capture() {
        let mut s = Settings {
            audio: AudioMode::Microphone,
            ..Default::default()
        };
        for (playback, quiet, audio, active) in [
            (Playback::Idle, Quiet::Off, None, false),
            (
                Playback::Running,
                Quiet::Off,
                Some(AudioMode::Microphone),
                true,
            ),
            (Playback::Paused, Quiet::Off, None, false),
            (
                Playback::Running,
                Quiet::Off,
                Some(AudioMode::SystemAndMicrophone),
                true,
            ),
            (Playback::Paused, Quiet::On, None, false),
            (
                Playback::Running,
                Quiet::Off,
                Some(AudioMode::SystemPlayback),
                false,
            ),
            (Playback::Running, Quiet::Off, Some(AudioMode::Off), false),
        ] {
            s.report(Report {
                playback,
                quiet,
                running_audio: audio,
                ..Default::default()
            });
            let tooltip = crate::tray::tooltip("status".into(), s.live_microphone());
            assert_eq!(tooltip.contains("Microphone capture requested"), active);
            assert_eq!(
                s.tray_menu().contains(
                    &rune::TrayItem::action("pause", "Stop microphone & pause wallpaper")
                        .enabled(!s.playback_switch_disabled())
                ),
                active
            );
        }
    }
    #[test]
    fn engine_without_audio_ignores_saved_playback_overrides() {
        use crate::audio_preferences::{Override, Store};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private");
        let path = PathBuf::from("/music.glsl");
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            generation: 1,
            worker: Some(worker),
            output: Some(DisplayTarget::All),
            confirmed_shader: Some(path.clone()),
            supports_wallpaper_audio: false,
            audio_preferences: Store::load(&dir),
            ..Default::default()
        };
        let item = Override {
            audio: Some(AudioMode::SystemPlayback),
            time_reactive: Some(true),
            ..Default::default()
        };
        s.audio_preferences.save_item(&path, item.clone()).unwrap();
        s.apply(&mut Tx::default());
        let Job(
            _,
            Action::Apply(_, _, _, AudioMode::Off, AudioRecipe::ShaderOnly, controls, _, _, _, _),
            _,
        ) = jobs.try_recv().unwrap()
        else {
            panic!("expected silent Apply")
        };
        assert_eq!(controls, papertoy_profile_store::AudioControls::default());
        assert_eq!(Store::load(&dir).item(&path), item);
        assert!(Store::load(&dir).global().is_none());
    }

    #[test]
    fn apply_saves_raw_audio_defaults_but_sends_the_resolved_values() {
        use crate::audio_preferences::{Global, Override, Store};
        use papertoy_profile_store::AudioControls;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("profile");
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(worker),
            supports_wallpaper_audio: true,
            audio_preferences: Store::load(&dir),
            ..Default::default()
        };
        let path = PathBuf::from("/music.glsl");
        let global = Global {
            audio: AudioMode::SystemPlayback,
            audio_app: None,
            recipe: AudioRecipe::SoftGlow,
            controls: AudioControls {
                time_reactive: true,
                time_strength_percent: 200,
                ..Default::default()
            },
            beat_clock: Default::default(),
        };
        let report = || Report {
            id: 1,
            restored: Some((
                DisplayTarget::All,
                Default::default(),
                global.audio,
                global.recipe,
                global.controls,
                Default::default(),
                path.clone(),
            )),
            ..Default::default()
        };
        s.generation = 1;
        s.report(report());
        assert_eq!(
            s.audio_draft
                .global(s.audio, s.recipe, s.beat_clock.settings().unwrap())
                .unwrap(),
            global
        );
        s.audio_preferences
            .save_item(
                &path,
                Override {
                    recipe_strength_percent: Some(25),
                    time_strength_percent: Some(50),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(jobs.try_recv().is_err());
        s.apply(&mut Tx::default());
        let Job(
            _,
            Action::Apply(ShaderSource::Confirmed, _, _, audio, recipe, controls, _, _, _, _),
            _,
        ) = jobs.try_recv().unwrap()
        else {
            panic!("expected Apply")
        };
        assert_eq!((audio, recipe), (global.audio, global.recipe));
        assert_eq!(controls.recipe_strength_percent, 25);
        assert_eq!(controls.time_strength_percent, 50);
        assert_eq!(Store::load(&dir).global(), Some(global.clone()));
        let mut fresh = Settings {
            supports_wallpaper_audio: true,
            audio_preferences: Store::load(&dir),
            generation: 1,
            ..Default::default()
        };
        fresh.load_audio(fresh.audio_preferences.global().unwrap());
        let mut restored = report();
        restored.restored.as_mut().unwrap().4 = controls;
        fresh.report(restored);
        assert_eq!(
            fresh
                .audio_draft
                .global(
                    fresh.audio,
                    fresh.recipe,
                    fresh.beat_clock.settings().unwrap(),
                )
                .unwrap(),
            global
        );
    }

    #[test]
    fn library_cue_follows_the_confirmed_shader() {
        let mut s = Settings {
            confirmed_shader: Some("/library/Tidelines.glsl".into()),
            ..Default::default()
        };
        let notice = library_confirmed_notice(&s).expect("a restored shader needs a cue");
        assert!(notice.contains("saved version of Tidelines"), "{notice}");
        s.choose_shader("/library/Tidelines.glsl".into());
        assert_eq!(library_confirmed_notice(&s), None);
    }
    #[test]
    fn restored_bundle_previews_snapshot_until_explicit_library_selection() {
        let root = tempfile::tempdir().unwrap();
        let bytes = crate::bundle::fixture();
        let snapshot =
            papertoy_profile_store::snapshots::install_bundle(root.path(), &bytes).unwrap();
        let path = root.path().join("Feedback.ptbundle");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut s = Settings {
            profile_dir: root.path().to_owned(),
            confirmed_shader: Some(path.clone()),
            confirmed_bundle: Some(snapshot),
            window_open: true,
            catalog_worker: Some(tx),
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec![path.clone()],
            ..Default::default()
        }));
        assert_eq!(s.preview_target().unwrap().0.read().unwrap(), bytes);
        s.choose_shader(path.clone());
        assert_eq!(s.preview_target().unwrap().0, Document::Library(path));
        assert!(s.copy_notice.contains("Read-only") && !s.editor.open && rx.try_recv().is_err());
    }
    #[test]
    fn collapsed_editor_prefetch_never_opens_and_ignores_old_selection() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("A.glsl");
        let b = root.path().join("B.glsl");
        std::fs::write(&a, "old source").unwrap();
        std::fs::write(&b, "current source").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut s = Settings {
            catalog_worker: Some(tx),
            window_open: true,
            library: root.path().to_owned(),
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec![a.clone(), b.clone()],
            ..Default::default()
        }));
        let Command::EditCopy(old) = rx.try_recv().unwrap() else {
            panic!("expected the automatic source request")
        };
        crate::editor::select(&mut s, &mut Tx::default(), b.clone());
        let Command::EditCopy(current) = rx.try_recv().unwrap() else {
            panic!("expected the source request for the new selection")
        };
        crate::editor::open_copy(
            &mut s,
            &mut Tx::default(),
            old,
            crate::shader_files::read(root.path(), &a),
        );
        assert!(!s.editor.open);
        crate::editor::open_copy(
            &mut s,
            &mut Tx::default(),
            current,
            crate::shader_files::read(root.path(), &b),
        );
        assert!(s.editor.matches(&b));
        assert!(!s.editor.open);
        assert!(crate::editor::banner(&s, crate::appearance::kit(true, false)).is_none());
        assert!(!s.editor.dirty());
        s.sync_editor(true);
        assert!(s.editor.open);
    }

    #[test]
    fn preview_completion_after_selection_changes_cannot_update_the_new_shader() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            validator: Some(tx),
            preview_enabled: true,
            still_only: true,
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into(), "/B.glsl".into()],
            ..Default::default()
        }));
        let Request::Preview(old) = rx.try_recv().unwrap() else {
            panic!("expected preview")
        };
        assert_eq!(old.document, Document::Library("/A.glsl".into()));
        s.choose_shader("/B.glsl".into());
        assert!(rx.try_recv().is_err(), "old preview is still in flight");
        s.preview_finished(old, Err("late reply".into()));
        assert!(s.preview_image.is_none() && !s.preview_notice.contains("late reply"));
        assert!(
            matches!(rx.try_recv(), Ok(Request::Preview(req)) if req.document == Document::Library("/B.glsl".into()))
        );
    }

    #[test]
    fn desktop_meter_is_opt_in_visibility_scoped_and_does_not_commit_on_samples() {
        let s = Settings {
            window_open: true,
            meter_window_visible: true,
            meter_renderer: Some(7),
            playback: Playback::Running,
            running_audio: Some(AudioMode::SystemPlayback),
            meter: Some(Default::default()), // Test beat surfaces must stay independent.
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(s, view, (1000., 820.), rune::Env::new(true, 1.));
        rt.frame(0.);
        let demand = rt.state.live_meter.clone();
        assert!(demand.ticket(7).is_none());
        assert!(rt.find("live-meter-Bass").is_none());
        click(&mut rt, "live-desktop-meter-toggle");
        settle_layout(&mut rt);
        let ticket = demand.ticket(7).unwrap_or_else(|| {
            panic!(
                "visible opt-in bars: viewport {:?}, bars {:?}",
                rt.state.meter_geometry.viewport.get(),
                rt.state.meter_geometry.bars.get()
            )
        });
        let commits = rt.stats.commits;
        assert!(demand.publish(ticket, [255; 4]));
        rt.frame(0.);
        assert_eq!(rt.stats.commits, commits);
        assert_eq!(rt.state.generation, 0);
        let pixel = |bar: &rune::Pixels| bar.with_rgba(|_, _, rgba| rgba[..4].to_vec());
        assert_eq!(pixel(&demand.bars()[0]).unwrap(), [59, 196, 163, 255]);
        assert!(pixel(&rt.state.meter.as_ref().unwrap()[0]).is_none());
        click(&mut rt, "Shader & Audio");
        assert!(demand.ticket(7).is_none());
        assert!(!demand.publish(ticket, [255; 4]));
        assert_eq!(pixel(&demand.bars()[0]).unwrap(), [76, 85, 101, 255]);
        assert!(rt.find("live-desktop-meter-toggle").is_none());
        click(&mut rt, "Shader & Audio");
        settle_layout(&mut rt);
        let new_ticket = demand.ticket(7).expect("visible again");
        assert_ne!(new_ticket, ticket);
        assert!(!demand.publish(ticket, [255; 4]));
        click(&mut rt, "live-desktop-meter-toggle");
        assert!(demand.ticket(7).is_none());
        assert!(!demand.publish(new_ticket, [255; 4]));
    }

    #[test]
    fn desktop_meter_revokes_on_hide_pause_quiet_and_renderer_or_workspace_change() {
        for cause in [
            "hide",
            "close",
            "pause",
            "quiet",
            "stopped",
            "replacement",
            "pipes",
            "milkdrop",
            "mic",
            "mixed",
            "legacy",
        ] {
            let (tx, jobs) = std::sync::mpsc::sync_channel(2);
            let mut s = Settings {
                worker: Some(tx),
                window_open: true,
                meter_window_visible: true,
                meter_panel_visible: true,
                meter_renderer: Some(1),
                playback: Playback::Running,
                running_audio: Some(AudioMode::SystemPlayback),
                live_meter_opt_in: true,
                pipes_renderer: Some("/pipes".into()),
                drop_renderer: Some("/milkdrop".into()),
                ..Default::default()
            };
            s.sync_meter_demand();
            let ticket = s.live_meter.ticket(1).unwrap();
            assert!(s.live_meter.publish(ticket, [128; 4]));
            match cause {
                "hide" => s.set_meter_window_visible(false),
                "close" => s.preview_window_closed(),
                "pause" => {
                    s.send(Action::Pause);
                    assert!(matches!(jobs.try_recv().unwrap().1, Action::Pause));
                }
                "quiet" => {
                    s.send(Action::SetQuiet(true));
                    assert!(matches!(jobs.try_recv().unwrap().1, Action::SetQuiet(true)));
                }
                "stopped" => s.report(Report::default()),
                "replacement" => s.report(Report {
                    meter_renderer: Some(2),
                    playback: Playback::Running,
                    running_audio: Some(AudioMode::SystemPlayback),
                    ..Default::default()
                }),
                "pipes" => s.switch_workspace(Workspace::Pipes),
                "milkdrop" => s.switch_workspace(Workspace::Drop),
                "mic" | "mixed" | "legacy" => s.report(Report {
                    playback: Playback::Running,
                    running_audio: Some(match cause {
                        "mic" => AudioMode::Microphone,
                        "mixed" => AudioMode::SystemAndMicrophone,
                        _ => AudioMode::SystemPlayback,
                    }),
                    ..Default::default()
                }),
                _ => unreachable!(),
            }
            assert!(s.live_meter.ticket(1).is_none(), "{cause}");
            assert!(!s.live_meter.publish(ticket, [255; 4]), "{cause}");
            assert_eq!(
                s.live_meter.bars()[0]
                    .with_rgba(|_, _, rgba| rgba[..4].to_vec())
                    .unwrap(),
                [76, 85, 101, 255],
                "{cause}"
            );
            if cause == "replacement" {
                assert!(s.live_meter.ticket(2).is_some());
            }
            if cause == "close" {
                assert!(s.meter_panel_visible); // Rune can reuse an unchanged viewport.
                s.set_meter_window_visible(true);
                assert!(s.live_meter.ticket(1).is_none());
                s.window_open = true;
                s.sync_meter_demand();
                assert_ne!(s.live_meter.ticket(1).unwrap(), ticket);
            }
        }
    }

    #[test]
    fn test_beat_from_still_keeps_off_and_syncs_meter_without_tick_rebuilds() {
        let (control, _wake) = crate::live_preview::Control::channel();
        let mut s = Settings {
            live_preview: Some(control),
            window_open: true,
            still_only: true,
            supports_wallpaper_audio: true,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into()],
            ..Default::default()
        }));
        let mut rt = rune::Runtime::new(s, view, (1000., 820.), rune::Env::new(true, 1.));
        rt.frame(0.);
        click(&mut rt, "Test beat");
        assert!(rt.state.test_beat && !rt.state.still_only);
        assert_eq!(rt.state.audio, AudioMode::Off);
        let initial = rt.state.live_generation.clone().unwrap();
        assert_eq!(
            initial.mode,
            Mode::TestBeat {
                params_hex: "016400000046008700640000".into(),
                channel0: false
            }
        );
        let frame = |bass| {
            Ok(Frame {
                pixels: vec![255; 384 * 216 * 4],
                meter: Some([0, bass, 70, 120, 180, 0, 0, 255]),
            })
        };
        assert!(rt.update_if(|s, _| s.live_frame(initial.clone(), frame(12))));
        assert!(!rt.update_if(|s, _| s.live_frame(initial.clone(), frame(230))));
        assert!(
            rt.state
                .preview_notice
                .contains("124 BPM · Simulated audio · No audio captured.")
        );
        rt.frame(0.);
        for label in ["Bass", "Mid", "Treble", "Kick"] {
            assert!(rt.find(&format!("meter-{label}")).is_some());
        }
        rt.state.brightness.0 = rune::TextEdit::new("52");
        rt.state.refresh_test_beat();
        assert!(rt.state.preview_image.is_some());
        assert!(!rt.state.live_frame(initial, frame(0)));
        let updated = rt.state.live_generation.clone().unwrap();
        assert!(
            matches!(&updated.mode, Mode::TestBeat { params_hex, .. } if params_hex.starts_with("0134"))
        );
        rt.state.brightness.0 = rune::TextEdit::new("");
        rt.state.refresh_test_beat();
        assert!(Arc::ptr_eq(
            rt.state.live_generation.as_ref().unwrap(),
            &updated
        ));
        rt.state.brightness = Default::default();
        click(&mut rt, "segment1");
        click(&mut rt, "community-DriftField");
        let community = rt.state.live_generation.clone().unwrap();
        assert_eq!(community.document, Document::Community("DriftField"));
        assert!(matches!(community.mode, Mode::TestBeat { .. }));
        assert!(rt.update_if(|s, _| s.live_frame(community, frame(210))));
        rt.frame(0.);
        assert!(rt.find("meter-Kick").is_some());
        click(&mut rt, "Test beat");
        assert!(!rt.state.test_beat && rt.state.meter.is_none());
        assert_eq!(
            rt.state.live_generation.as_ref().unwrap().mode,
            Mode::Silent
        );
        assert_eq!(rt.state.audio, AudioMode::Off);
        rt.update(|s, _| {
            s.quiet = Quiet::On;
            s.sync_live_preview();
        });
        rt.frame(0.);
        click(&mut rt, "Test beat");
        assert!(!rt.state.test_beat && rt.state.live_generation.is_none());
    }

    #[test]
    fn live_default_switches_to_still_and_ignores_a_reply_after_turning_back_on() {
        let (control, _wake) = crate::live_preview::Control::channel();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            live_preview: Some(control),
            validator: Some(tx),
            preview_enabled: true,
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into()],
            ..Default::default()
        }));
        assert!(s.live_generation.is_some());
        assert!(rx.try_recv().is_err());

        s.still_only = true;
        s.sync_live_preview();
        assert!(s.live_generation.is_none());
        let Request::Preview(still) = rx.try_recv().unwrap() else {
            panic!("turning off live did not request a still")
        };

        s.still_only = false;
        s.sync_live_preview();
        s.preview_finished(still, Err("old still".into()));
        assert!(s.live_generation.is_some());
        assert!(!s.preview_notice.contains("old still"));
    }

    #[test]
    fn packaged_preview_uses_a_still_when_the_live_worker_is_unavailable() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            validator: Some(tx),
            preview_enabled: true,
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into()],
            ..Default::default()
        }));
        assert!(matches!(
            rx.try_recv(),
            Ok(Request::Preview(req)) if req.document == Document::Library("/A.glsl".into())
        ));
    }

    #[test]
    fn early_tray_action_cannot_replace_the_saved_draft_bootstrap() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(worker),
            ..Default::default()
        };
        s.toggle_quiet();
        s.toggle_screensaver_enabled();
        assert!(jobs.try_recv().is_err() && s.generation == 0);
        s.send(Action::LoadDraft);
        assert!(matches!(jobs.try_recv(), Ok(Job(1, Action::LoadDraft, 0))));
    }

    #[test]
    fn screensaver_reports_sync_tray_without_touching_wallpaper_status_or_preview() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let (live, _wake) = crate::live_preview::Control::channel();
        let mut s = Settings {
            worker: Some(worker),
            generation: 1,
            playback: Playback::Running,
            status: "Wallpaper running".into(),
            live_preview: Some(live),
            window_open: true,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into()],
            ..Default::default()
        }));
        let preview = s.live_generation.clone().unwrap();
        for (enabled, state, old_label, new_label) in [
            (
                false,
                ScreensaverState::Disabled,
                "Disable screensaver",
                "Enable screensaver",
            ),
            (
                true,
                ScreensaverState::Enabled,
                "Enable screensaver",
                "Disable screensaver",
            ),
        ] {
            s.toggle_screensaver_enabled();
            assert!(
                matches!(jobs.try_recv(), Ok(Job(2, Action::SetScreensaverEnabled(value), 0)) if value == enabled)
            );
            assert!(
                s.tray_menu()
                    .contains(&rune::TrayItem::action("screensaver", old_label).enabled(false))
            );
            s.toggle_screensaver_enabled();
            assert!(jobs.try_recv().is_err());
            s.report(Report {
                screensaver: true,
                screensaver_enabled: Some(state),
                ..Default::default()
            });
            assert!(!s.pending());
            assert!(
                s.tray_menu()
                    .contains(&rune::TrayItem::action("screensaver", new_label))
            );
            assert_eq!(s.generation, 1);
            assert_eq!(s.status, "Wallpaper running");
            assert!(s.playback == Playback::Running);
            assert!(Arc::ptr_eq(&preview, s.live_generation.as_ref().unwrap()));
        }

        s.quiet = Quiet::On;
        s.quiet_epoch = 1;
        s.playback = Playback::Paused;
        s.toggle_screensaver_enabled();
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job(2, Action::SetScreensaverEnabled(false), 1))
        ));
        s.report(Report {
            screensaver: true,
            screensaver_enabled: Some(ScreensaverState::Unavailable),
            text: "Could not save screensaver state".into(),
            ..Default::default()
        });
        assert!(s.screensaver_toggle_notice.starts_with("Could not save"));
        s.send(Action::SetQuiet(false));
        let status = s.status.clone();
        s.report(Report {
            screensaver_enabled: Some(ScreensaverState::Disabled),
            ..Default::default()
        });
        assert!(s.pending() && s.status == status && s.quiet == Quiet::On);
        assert!(
            s.tray_menu().contains(
                &rune::TrayItem::action("screensaver", "Enable screensaver").enabled(false)
            )
        );
        assert!(s.screensaver_toggle_notice.is_empty());
    }

    #[test]
    fn quiet_cancels_queued_still_and_off_does_not_request_a_replacement() {
        let (validate, incoming) = std::sync::mpsc::sync_channel(1);
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            validator: Some(validate),
            worker: Some(worker),
            preview_enabled: true,
            window_open: true,
            generation: 1,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into()],
            ..Default::default()
        }));
        s.toggle_quiet();
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job(2, Action::SetQuiet(true), 0))
        ));
        let Request::Preview(queued) = incoming.try_recv().unwrap() else {
            panic!("expected a queued preview");
        };
        assert!(queued.cancelled());
        s.toggle_quiet(); // An outstanding transaction also gates the tray callback.
        assert!(jobs.try_recv().is_err());
        s.report(Report {
            id: 2,
            quiet: Quiet::On,
            quiet_epoch: 1,
            ..Default::default()
        });
        assert!(s.previews_suppressed());
        s.send(Action::Resume);
        s.send(Action::Retry);
        s.send(Action::Apply(
            ShaderSource::Library("/A.glsl".into()),
            DisplayTarget::All,
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            100,
        ));
        assert!(jobs.try_recv().is_err());
        s.toggle_quiet();
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job(3, Action::SetQuiet(false), 1))
        ));
        s.report(Report {
            id: 3,
            quiet: Quiet::Off,
            quiet_epoch: 2,
            ..Default::default()
        });
        s.preview_finished(queued, Err("late reply".into()));
        s.sync_live_preview(); // Includes automatic editor and catalog updates.
        assert!(incoming.try_recv().is_err() && !s.preview_notice.contains("late reply"));
        s.choose_shader("/A.glsl".into());
        assert!(
            matches!(incoming.try_recv(), Ok(Request::Preview(request)) if !request.cancelled())
        );
    }

    #[test]
    fn quiet_cancels_live_generation_but_failed_save_can_preview_again() {
        let (live, _wake) = crate::live_preview::Control::channel();
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            live_preview: Some(live),
            worker: Some(worker),
            window_open: true,
            generation: 1,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into()],
            ..Default::default()
        }));
        let old = s.live_generation.clone().unwrap();
        s.toggle_quiet();
        assert!(matches!(
            jobs.try_recv(),
            Ok(Job(2, Action::SetQuiet(true), 0))
        ));
        assert!(s.live_generation.is_none());
        s.sync_live_preview();
        assert!(s.live_generation.is_none());
        assert!(!s.live_frame(old.clone(), Err("obsolete".into())));

        s.report(Report {
            id: 2,
            text: "Could not save Quiet mode: fixture fault.".into(),
            ..Default::default()
        });
        assert_eq!(s.quiet, Quiet::Off);
        assert!(s.status.starts_with("Could not save Quiet mode:"));
        assert!(!Arc::ptr_eq(&old, s.live_generation.as_ref().unwrap()));
    }

    #[test]
    fn quiet_profile_event_cancels_preview_without_overwriting_draft_or_pending_status() {
        let (live, _wake) = crate::live_preview::Control::channel();
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            live_preview: Some(live),
            worker: Some(worker),
            window_open: true,
            output: Some(DisplayTarget::All),
            generation: 1,
            ..Default::default()
        };
        s.refresh(Arc::new(Listing {
            files: vec!["/A.glsl".into()],
            ..Default::default()
        }));
        s.choose_shader("/A.glsl".into());
        let old = s.live_generation.clone().unwrap();
        s.apply(&mut Tx::default());
        assert!(matches!(jobs.try_recv(), Ok(Job(2, Action::Apply(..), 0))));
        let pending_text = s.status.clone();
        s.report(Report {
            id: 1,
            quiet_event: true,
            quiet_epoch: 1,
            quiet: Quiet::Off, // On and Off occurred between observations.
            text: "Quiet mode changed externally.".into(),
            ..Default::default()
        });
        assert!(s.pending() && s.status == pending_text);
        assert!(s.preference_draft.submitted.contains_key(&2));
        assert!(s.window_open && s.draft_explicit);
        assert_eq!(s.draft.as_deref(), Some(std::path::Path::new("/A.glsl")));
        assert!(s.live_generation.is_none() && !s.live_frame(old, Err("stale".into())));
        s.report(Report {
            id: 2,
            quiet_epoch: 1,
            text: "Quiet mode changed. Start wallpaper again when ready.".into(),
            ..Default::default()
        });
        assert!(!s.pending() && s.live_generation.is_none());
        s.apply(&mut Tx::default());
        assert!(matches!(jobs.try_recv(), Ok(Job(3, Action::Apply(..), 1))));
    }

    #[test]
    fn restored_shader_replaces_the_automatic_library_pick() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(tx),
            generation: 1,
            ..Default::default()
        };
        let listing = Arc::new(Listing {
            files: vec!["/A.glsl".into(), "/B.glsl".into()],
            ..Default::default()
        });
        s.refresh(listing);
        assert_eq!(s.draft.as_deref(), Some(std::path::Path::new("/A.glsl")));
        s.report(Report {
            id: 1,
            text: "Restored B".into(),
            restored: Some((
                DisplayTarget::All,
                Default::default(),
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                "/B.glsl".into(),
            )),
            restored_brightness: Some(100),
            retry: false,
            playback: Playback::Running,
            ..Default::default()
        });
        s.brightness = BrightnessDraft(rune::TextEdit::new("50"));
        s.apply(&mut Tx::default());
        assert!(matches!(
            rx.try_recv(),
            Ok(Job(2, Action::Apply(ShaderSource::Confirmed, .., 50), 0))
        ));
    }

    #[test]
    fn restore_updates_untouched_preferences_without_resetting_edits() {
        let mut s = Settings {
            output: Some(DisplayTarget::All),
            audio: AudioMode::SystemPlayback,
            recipe: AudioRecipe::SoftGlow,
            brightness: BrightnessDraft(rune::TextEdit::new("not a number")),
            ..Default::default()
        };
        for field in [
            Preference::Target,
            Preference::Audio,
            Preference::Brightness,
        ] {
            s.edit_preference(field);
        }
        let prefs = papertoy_profile_store::RenderPreferences {
            render_scale_percent: Some(75),
            fps_cap: Some(24),
            ..Default::default()
        };
        s.report(Report {
            restored: Some((
                DisplayTarget::Named("saved".into()),
                prefs,
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                "/saved.glsl".into(),
            )),
            ..Default::default()
        });
        // READY may arrive on a later Retry after the saved display reconnects.
        s.report(Report {
            restored_brightness: Some(27),
            ..Default::default()
        });
        assert!(s.output == Some(DisplayTarget::All));
        assert!(s.audio == AudioMode::SystemPlayback && s.recipe == AudioRecipe::SoftGlow);
        assert_eq!(s.brightness.0.text, "not a number");
        assert_eq!(s.display_draft.preferences().unwrap(), prefs);
    }

    #[test]
    fn confirmed_render_values_never_replace_local_defaults_or_pending_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(&dir.path().join("private"));
        let defaults = papertoy_profile_store::RenderPreferences {
            render_scale_percent: None,
            resolution: Some([640, 480]),
            fps_cap: Some(30),
        };
        let effective = papertoy_profile_store::RenderPreferences {
            render_scale_percent: None,
            resolution: Some([320, 240]),
            fps_cap: Some(24),
        };
        store
            .save_wallpaper(Wallpaper {
                policy: Policy::UseShader,
                defaults,
            })
            .unwrap();
        let mut s = Settings {
            render_preferences: store,
            display_draft: defaults.into(),
            ..Default::default()
        };
        let report = || Report {
            restored: Some((
                DisplayTarget::All,
                effective,
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                "/saved.glsl".into(),
            )),
            ..Default::default()
        };
        s.report(report());
        assert_eq!(s.display_draft.preferences().unwrap(), defaults);
        s.render_policy = Policy::Override;
        s.display_draft = Default::default();
        s.edit_preference(Preference::Render);
        s.report(report());
        assert_eq!(s.display_draft.preferences().unwrap(), Default::default());
        assert_eq!(s.render_policy, Policy::Override);
        assert_eq!(s.render_preferences.wallpaper().unwrap().defaults, defaults);
    }

    #[test]
    fn retry_confirms_parked_apply_without_consuming_newer_edits() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(tx),
            ..Default::default()
        };
        s.edit_preference(Preference::Render);
        s.edit_preference(Preference::Brightness);
        s.send(Action::Apply(
            ShaderSource::Confirmed,
            DisplayTarget::All,
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            40,
        ));
        assert!(matches!(rx.try_recv(), Ok(Job(1, Action::Apply(..), 0))));
        s.report(Report {
            id: 1,
            waiting_apply: Some(1),
            ..Default::default()
        });
        s.edit_preference(Preference::Brightness);
        s.send(Action::Retry);
        assert!(matches!(rx.try_recv(), Ok(Job(2, Action::Retry, 0))));
        s.report(Report {
            id: 2,
            confirmed_apply: Some(1),
            ..Default::default()
        });
        assert!(!s.preference_edited(Preference::Render));
        assert!(s.preference_edited(Preference::Brightness));
        assert!(s.preference_draft.submitted.is_empty());
    }

    #[test]
    fn all_displays_keeps_percentages_on_mixed_outputs() {
        use crate::render_preferences::Quality;
        for (quality, percent) in [(Quality::Balanced, 75), (Quality::Economy, 50)] {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let tmp = tempfile::tempdir().unwrap();
            let mut s = Settings {
                worker: Some(tx),
                generation: 1,
                output: Some(DisplayTarget::All),
                outputs: vec!["DP-1".into(), "DP-2".into()],
                output_sizes: [("DP-1".into(), [1920, 1080]), ("DP-2".into(), [3840, 2160])].into(),
                confirmed_shader: Some(tmp.path().join("example.glsl")),
                render_preferences: Store::load(&tmp.path().join("private")),
                ..Default::default()
            };
            s.display_draft.quality = quality;
            s.override_drafts
                .entry("disconnected".into())
                .or_default()
                .quality = Quality::Economy;
            s.apply(&mut Tx::default());
            let Job(
                _,
                Action::Apply(_, DisplayTarget::All, global, _, _, _, _, overrides, _, _),
                _,
            ) = rx.try_recv().unwrap()
            else {
                panic!("expected Apply on All Displays")
            };
            assert_eq!(global.render_scale_percent, Some(percent));
            assert_eq!(global.resolution, None);
            assert_eq!(overrides["disconnected"].render_scale_percent, Some(50));
        }
    }

    #[test]
    fn apply_resolves_presets_before_shader_and_connector_precedence() {
        use crate::render_preferences::Quality;
        use papertoy_profile_store::RenderPreferences;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let tmp = tempfile::tempdir().unwrap();
        let shader = tmp.path().join("example.glsl");
        let mut s = Settings {
            worker: Some(tx),
            generation: 1,
            output: Some(DisplayTarget::Named("DP-1".into())),
            outputs: vec!["DP-1".into()],
            confirmed_shader: Some(shader.clone()),
            render_preferences: Store::load(&tmp.path().join("private")),
            ..Default::default()
        };
        s.render_preferences
            .save_recommendation(
                &shader,
                RenderPreferences {
                    render_scale_percent: None,
                    resolution: Some([640, 480]),
                    fps_cap: Some(24),
                },
            )
            .unwrap();
        s.display_draft.quality = Quality::Balanced;
        s.override_drafts.entry("DP-1".into()).or_default().quality = Quality::Economy;
        s.override_drafts.entry("DP-2".into()).or_default();
        s.apply(&mut Tx::default());
        let Job(_, Action::Apply(_, _, effective, _, _, _, _, overrides, _, _), _) =
            rx.try_recv().unwrap()
        else {
            panic!("expected Apply")
        };
        assert_eq!(
            effective,
            RenderPreferences {
                render_scale_percent: Some(50),
                resolution: None,
                fps_cap: Some(24)
            }
        );
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides["DP-1"].render_scale_percent, Some(50));
        assert_eq!(overrides["DP-1"].fps_cap, None);
        let raw = s.render_preferences.wallpaper().unwrap().defaults;
        assert_eq!(raw.render_scale_percent, Some(75));
        assert_eq!(raw.fps_cap, None);
    }

    #[test]
    fn paused_toolbar_offers_explicit_apply_unless_quiet_is_unavailable_or_starting() {
        for (quiet, quiet_starting) in [
            (Quiet::On, false),
            (Quiet::Off, false),
            (Quiet::Unavailable, false),
            (Quiet::On, true),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let new_shader = PathBuf::from("/new.glsl");
            let mut s = Settings {
                worker: Some(tx),
                generation: 1,
                playback: Playback::Paused,
                output: Some(DisplayTarget::All),
                confirmed_shader: Some("/saved-microphone.glsl".into()),
                supports_wallpaper_audio: true,
                audio_preferences: crate::audio_preferences::Store::load(
                    &tmp.path().join("profile"),
                ),
                audio: AudioMode::Microphone,
                quiet,
                quiet_starting,
                quiet_epoch: 3,
                listing: Arc::new(Listing {
                    files: vec![new_shader.clone()],
                    ..Default::default()
                }),
                ..Default::default()
            };
            s.choose_shader(new_shader.clone());
            s.set_audio_mode(AudioMode::SystemPlayback);
            let mut rt = rune::Runtime::new(s, view, (900., 650.), rune::Env::new(true, 1.));
            rt.frame(0.);
            assert!(rt.find("playback").is_some());
            click(&mut rt, "Apply wallpaper");
            if quiet == Quiet::Unavailable || quiet_starting {
                rt.state.apply(&mut Tx::default());
                assert!(rx.try_recv().is_err());
            } else {
                let Job(2, action, 3) = rx.try_recv().unwrap() else {
                    panic!("wrong request")
                };
                let action = match (quiet, action) {
                    (Quiet::On, Action::ExitQuietThen(inner)) => *inner,
                    (Quiet::Off, action) => action,
                    _ => panic!("expected explicit Quiet override"),
                };
                assert!(
                    matches!(action, Action::Apply(ShaderSource::Library(path), _, _, AudioMode::SystemPlayback, ..) if path == new_shader)
                );
            }
        }
    }

    #[test]
    fn apply_queues_behind_cancellation_without_waiting_for_its_report() {
        for change in ["cancel", "shader", "audio"] {
            let tmp = tempfile::tempdir().unwrap();
            let (worker, jobs) = std::sync::mpsc::sync_channel(2);
            let old = PathBuf::from("/old.glsl");
            let new = PathBuf::from("/new.glsl");
            let mut s = Settings {
                worker: Some(worker),
                generation: 7,
                playback: Playback::Paused,
                output: Some(DisplayTarget::All),
                supports_wallpaper_audio: true,
                audio_preferences: crate::audio_preferences::Store::load(
                    &tmp.path().join("profile"),
                ),
                audio: AudioMode::Microphone,
                listing: Arc::new(Listing {
                    files: vec![new.clone(), old.clone()],
                    ..Default::default()
                }),
                draft: Some(old.clone()),
                microphone_prompt: Some((7, AudioMode::Microphone, "old on All Displays".into())),
                ..Default::default()
            };
            match change {
                "shader" => s.choose_shader(new.clone()),
                "audio" => s.set_audio_mode(AudioMode::Off),
                _ => s.send(Action::CancelMicrophone),
            }
            let mut rt = rune::Runtime::new(s, view, (900., 650.), rune::Env::new(true, 1.));
            rt.frame(0.);
            click(&mut rt, "Apply wallpaper");
            assert!(matches!(
                jobs.try_recv(),
                Ok(Job(8, Action::CancelMicrophone, 0))
            ));
            let Job(9, Action::Apply(ShaderSource::Library(path), _, _, mode, ..), 0) =
                jobs.try_recv().unwrap()
            else {
                panic!("expected immediate Apply after {change}");
            };
            assert_eq!(path, if change == "shader" { new } else { old });
            assert_eq!(
                mode,
                if change == "audio" {
                    AudioMode::Off
                } else {
                    AudioMode::Microphone
                }
            );
            rt.state.report(Report {
                id: 8,
                playback: Playback::Paused,
                ..Default::default()
            });
            assert_eq!(rt.state.generation, 9);
            assert!(rt.state.pending());
            rt.state.report(Report {
                id: 9,
                playback: Playback::Paused,
                microphone_prompt: mode
                    .uses_microphone()
                    .then(|| (9, mode, "new request".into())),
                ..Default::default()
            });
            assert!(!rt.state.pending());
            assert_eq!(rt.state.microphone_prompt.is_some(), mode.uses_microphone());
        }
    }

    #[test]
    fn missing_draft_cannot_submit_or_be_replaced_by_a_new_index() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(tx),
            generation: 1,
            output: Some(DisplayTarget::Named("display".into())),
            ..Default::default()
        };
        let listing = |paths: &[&str]| {
            Arc::new(Listing {
                files: paths.iter().map(PathBuf::from).collect(),
                ..Default::default()
            })
        };
        assert!(s.refresh(listing(&["/cyan"])));
        assert!(!s.refresh(listing(&["/cyan"])));
        s.refresh(listing(&["/amber"]));
        assert_eq!(s.available(), None);
        s.apply(&mut Tx::default());
        assert!(rx.try_recv().is_err());
        s.refresh(listing(&["/amber", "/cyan"]));
        s.apply(&mut Tx::default());
        assert!(
            matches!(rx.try_recv(), Ok(Job(2, Action::Apply(ShaderSource::Library(p), ..), 0)) if p == std::path::Path::new("/cyan"))
        );
    }
    #[test]
    fn playback_status_stays_with_control_unless_it_disappears() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(tx),
            playback_focused: true,
            ..Default::default()
        };
        for (action, playback) in [
            (Action::Pause, Playback::Paused),
            (Action::Resume, Playback::Idle),
        ] {
            s.send(action);
            let Job(id, _, _) = rx.try_recv().unwrap();
            assert!(s.status_kind.pending() && s.status_kind.describes_playback());
            s.report(Report {
                id,
                text: "result".into(),
                restored: None,
                restored_brightness: None,
                retry: false,
                playback,
                ..Default::default()
            });
            assert!(!s.status_kind.pending());
            assert_eq!(
                s.status_kind.describes_playback(),
                playback != Playback::Idle
            );
        }
    }
    #[test]
    fn pending_submission_and_old_result_cannot_target_new_draft() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            worker: Some(tx),
            ..Settings::default()
        };
        s.send(Action::Apply(
            ShaderSource::Library("/first".into()),
            DisplayTarget::Named("A".into()),
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            100,
        ));
        s.draft = Some("/second".into());
        s.send(Action::Retry);
        assert!(
            matches!(rx.try_recv(),Ok(Job(1,Action::Apply(ShaderSource::Library(p),_,_,AudioMode::Off,AudioRecipe::ShaderOnly,_,_,_,_,100),0)) if p==std::path::Path::new("/first"))
        );
        assert!(rx.try_recv().is_err());
        s.report(Report {
            id: 0,
            text: "stale".into(),
            restored: None,
            restored_brightness: None,
            retry: true,
            playback: Playback::Idle,
            ..Default::default()
        });
        assert!(s.status_kind == StatusKind::Pending && !s.retry && s.status != "stale");
        s.report(Report {
            id: 1,
            text: "confirmed first".into(),
            restored: None,
            restored_brightness: None,
            retry: false,
            playback: Playback::Running,
            ..Default::default()
        });
        assert!(
            !s.status_kind.pending()
                && s.draft.as_deref() == Some(std::path::Path::new("/second"))
                && s.status == "confirmed first"
        );
    }

    #[test]
    fn emblem_only_animates_when_window_is_open_and_playback_is_running() {
        let mut s = Settings {
            window_open: false,
            playback: Playback::Running,
            quiet: Quiet::Off,
            ..Default::default()
        };
        assert!(!s.emblem_active());
        s.window_open = true;
        assert!(s.emblem_active());
        s.playback = Playback::Paused;
        assert!(!s.emblem_active());
        s.playback = Playback::Idle;
        assert!(!s.emblem_active());
        s.playback = Playback::Running;
        s.quiet = Quiet::On;
        assert!(!s.emblem_active());
        s.quiet = Quiet::Off;
        s.preview_window_closed();
        assert!(!s.emblem_active());
    }
}
