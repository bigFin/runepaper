//! Serialized worker: confirmed snapshots never come back from the UI.
#[cfg(test)]
mod tests;
use crate::{
    playback_gate::PlaybackGate,
    recovery::{self, Intent},
    screensaver::{self, ScreensaverState},
    wire::{self, Renderer},
};
use papertoy_profile_store::{
    self as store, AudioControls, AudioMode, AudioRecipe, ConfirmedProfile, DisplayTarget,
    OutputOverrides, RenderPreferences, SavedProfile, StoreError,
};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
    mpsc::{Receiver, RecvTimeoutError},
};
use std::time::{Duration, Instant};

const QUIET_POLL: Duration = Duration::from_millis(150);
const SAVE_POLL: Duration = Duration::from_millis(25);

pub enum ShaderSource {
    Library(PathBuf),
    Imported(PathBuf, blake3::Hash),
    Confirmed,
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
    SetQuiet(bool),
    Apply(
        ShaderSource,
        DisplayTarget,
        RenderPreferences,
        AudioMode,
        AudioRecipe,
        AudioControls,
        OutputOverrides,
        u8,
    ),
    ApplyPipes(ConfirmedProfile),
    PipesScreensaver(store::Engine),
    UseAsScreensaver(PathBuf),
    SetScreensaverEnabled(bool),
    Retry,
}
pub struct Job(pub u64, pub Action, pub u64);
#[derive(Default, Copy, Clone, PartialEq, Eq)]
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
    pub save_progress: bool,
    pub save_stop: Option<SaveStop>,
    pub microphone_prompt: Option<(u64, AudioMode, String)>,
    pub running_audio: Option<AudioMode>,
    pub id: u64,
    pub text: String,
    pub screensaver: bool,
    pub screensaver_enabled: Option<ScreensaverState>,
    pub restored: Option<RestoredDraft>,
    pub restored_pipes: Option<ConfirmedProfile>,
    pub restored_bundle: Option<store::BundleRef>,
    pub restored_brightness: Option<u8>,
    pub confirmed_apply: Option<u64>,
    pub waiting_apply: Option<u64>,
    pub retry: bool,
    pub playback: Playback,
    pub quiet: Quiet,
    pub quiet_epoch: u64,
    pub quiet_event: bool,
}

// A single-use interruption slot belongs to exactly one save. Closing it and
// reading the last request is atomic: a late click must use the normal inbox.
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
    expected: Option<SavedProfile>,
    restore: bool,
    initialize_draft: bool,
    apply_id: Option<u64>,
}
// Only a reply to the current prompt may enter the confirmed branch.
// Neither a parked candidate nor a profile can carry authorization.
enum Submission {
    Request(Candidate),
    Confirmed(Candidate),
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
enum OwnedRenderer {
    PaperToy(Renderer),
    Pipes(crate::pipes::PipesRenderer),
}
impl OwnedRenderer {
    fn paper(&self) -> Option<&Renderer> {
        match self {
            Self::PaperToy(r) => Some(r),
            _ => None,
        }
    }
    fn audio(&self) -> AudioMode {
        self.paper().map_or(AudioMode::Off, |r| r.audio)
    }
    fn poll_output_lost(&mut self, guard: &mut dyn FnMut() -> io::Result<()>) -> io::Result<bool> {
        match self {
            Self::PaperToy(r) => r.poll_output_lost(guard),
            Self::Pipes(r) => Ok(r.event()? == Some(false)),
        }
    }
}
pub struct Controller {
    pub pipes_bin: Option<PathBuf>,
    restored_pipes: Option<ConfirmedProfile>,
    bin: PathBuf,
    runtime: PathBuf,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    renderer: Option<OwnedRenderer>,
    saved: Option<SavedProfile>,
    restored: Option<RestoredDraft>,
    restored_brightness: Option<u8>,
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
            runtime,
            dir,
            stop,
            pipes_bin: None,
            restored_pipes: None,
            renderer: None,
            saved: None,
            restored: None,
            restored_brightness: None,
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
        format!(
            "Recovery needed at {}: {why}. Inspect the file, then Retry without starting playback.",
            self.dir.join(store::PROFILE_FILENAME).display()
        )
    }
    fn blocked_by_witness(&mut self, why: impl std::fmt::Display) -> String {
        // A rejected witness revokes our own playback. Ordinary I/O failure
        // without a witness does not revoke a renderer already authorized.
        if self.renderer.take().is_some() && self.saved.is_some() {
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
                if let Some(record) = &saved
                    && (self.pipes_bin.is_none()
                        || !matches!(record.profile.engine, store::Engine::Pipes { .. }))
                {
                    wire::shader(&record.profile).map_err(io::Error::other)?;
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
        self.saved = saved.clone();
        self.recovery = false;
        Ok(saved)
    }
    fn set_draft(&mut self, profile: &ConfirmedProfile) -> Result<u8, String> {
        if matches!(profile.engine, store::Engine::Pipes { .. }) {
            self.restored_pipes = Some(profile.clone());
            self.restored = None;
            return Ok(store::FULL_BRIGHTNESS);
        }
        self.restored_pipes = None;
        let shader = wire::shader(profile)?;
        self.restored = Some((
            profile.selected_output.clone(),
            profile.render,
            shader.audio,
            shader.recipe,
            shader.audio_controls,
            profile.overrides.clone(),
            PathBuf::from(shader.shader_path),
        ));
        Ok(shader.brightness)
    }
    fn load_draft(&mut self) -> Result<String, String> {
        let saved = self.load()?;
        self.retry = false;
        if let Some(saved) = &saved {
            self.restored_brightness = Some(self.set_draft(&saved.profile)?);
        }
        if self.quiet().blocks_playback() {
            Ok(self.quiet().status().into())
        } else if self.renderer.is_some() {
            Ok("Saved wallpaper inspected. Running wallpaper is unchanged.".into())
        } else if self
            .restored
            .as_ref()
            .is_some_and(|draft| draft.2.uses_microphone())
        {
            Ok("Saved wallpaper requests microphone capture. Open Settings and confirm before starting playback.".into())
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
        self.microphone_prompt = None;
        // A different Off record can mean we missed a whole On/Off cycle.
        // Don't keep an old renderer or allow Retry to replay anything parked.
        if self.renderer.take().is_some() && self.saved.is_some() {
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
    fn set_quiet(&mut self, enabled: bool) -> Result<String, String> {
        self.set_quiet_with(enabled, crate::quiet::set_enabled)
    }
    fn set_quiet_with(
        &mut self,
        enabled: bool,
        persist: impl FnOnce(&Path, bool) -> io::Result<()>,
    ) -> Result<String, String> {
        let result = persist(&self.dir, enabled);
        // A directory sync can fail after publication, in either direction.
        let change = self.refresh_quiet();
        result.map_err(|e| format!("Could not save Quiet mode: {e}. {}", self.quiet().status()))?;
        if self.quiet() != if enabled { Quiet::On } else { Quiet::Off } {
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
    ) -> Result<String, String> {
        let saved = self.load()?;
        self.waiting = None;
        self.retry = false;
        let Some(saved) = saved else {
            self.paused = false;
            self.renderer.take();
            if required {
                return Err(
                    "No saved wallpaper. Choose a shader and Apply wallpaper first.".into(),
                );
            }
            return Ok("Idle. Choose a shader and apply it.".into());
        };
        // Preserve the saved connector/overrides in the editor even when a
        // disconnected output cannot start. Brightness is reported on READY.
        if initialize_draft {
            self.set_draft(&saved.profile)?;
        }
        self.submit(
            gate,
            id,
            Submission::Request(Candidate {
                expected: Some(saved.clone()),
                profile: saved.profile,
                restore: true,
                initialize_draft,
                apply_id: None,
            }),
            &mut |_| {},
        )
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
        let prompt = self.microphone_prompt.take();
        let stale = quiet_epoch != self.quiet.epoch;
        if self.quiet().blocks_playback() || stale {
            match action {
                #[cfg(test)]
                Action::Restore | Action::LoginRestore => {
                    self.defer_restore = true;
                    return self.load_draft();
                }
                Action::Apply(..)
                | Action::ApplyPipes(_)
                | Action::Resume
                | Action::Retry
                | Action::ConfirmMicrophone(_) => {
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
        if stale && matches!(action, Action::SetQuiet(_)) {
            return Err(format!(
                "Quiet mode changed. {} Try again.",
                self.quiet().status()
            ));
        }
        match action {
            #[cfg(test)]
            Action::Restore => self.restore(&self.playback_gate()?, id, false, true),
            #[cfg(test)]
            Action::LoginRestore => self.restore(&self.playback_gate()?, id, true, true),
            Action::LoadDraft => {
                self.defer_restore = true;
                self.load_draft()
            }
            Action::CancelMicrophone => {
                // Let a paused user apply a silent draft instead of forcing
                // them to resume the saved microphone wallpaper first.
                if prompt.is_some() && self.renderer.is_none() {
                    self.paused = false;
                }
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
                if self.renderer.take().is_none() {
                    return Err("No running wallpaper to pause.".into());
                }
                self.paused = true;
                self.waiting = None;
                self.retry = false;
                Ok("Paused. Resume uses the saved wallpaper; your draft is unchanged.".into())
            }
            Action::SetQuiet(enabled) => self.set_quiet(enabled),
            Action::Resume => {
                let gate = self.playback_gate()?;
                if self.recovery && self.defer_restore {
                    return Err(
                        "Inspect the saved profile, then Retry to reload it before resuming."
                            .into(),
                    );
                }
                self.defer_restore = false;
                self.restore(&gate, id, true, false)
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
                            self.submit(&gate, id, Submission::Request(c), emit)
                        }
                        Ok(_) if witness.is_some() => Err(self.needs_inspection(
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
                    self.restore(&self.playback_gate()?, id, false, true)
                }
            }
            Action::PipesScreensaver(engine) => screensaver::save_pipes(&self.dir, &engine),
            Action::ApplyPipes(profile) => {
                let gate = self.playback_gate()?;
                if self.recovery {
                    return Err("Profile needs recovery. Inspect the file, then Retry.".into());
                }
                crate::pipes::args(&profile).map_err(|e| e.to_string())?;
                self.defer_restore = false;
                self.waiting = None;
                self.submit(
                    &gate,
                    id,
                    Submission::Request(Candidate {
                        profile,
                        expected: self.saved.clone(),
                        restore: false,
                        initialize_draft: false,
                        apply_id: Some(id),
                    }),
                    emit,
                )
            }
            Action::UseAsScreensaver(path) => save_screensaver(&self.dir, &path),
            Action::SetScreensaverEnabled(enabled) => self.set_screensaver_enabled(enabled),
            Action::Apply(
                shader,
                output,
                render,
                audio,
                recipe,
                audio_controls,
                overrides,
                brightness,
            ) => {
                let gate = self.playback_gate()?;
                if self.recovery {
                    return Err("Profile needs recovery. Inspect the file, then Retry.".into());
                }
                if matches!(&output, DisplayTarget::Named(name) if !wire::valid_output(name)) {
                    return Err("Expected one literal output name.".into());
                }
                audio_controls.validate(audio, recipe)?;
                store::validate_brightness(brightness)?;
                render.validate()?;
                store::validate_overrides(&overrides)?;
                let expected = match &shader {
                    ShaderSource::Imported(_, digest) => Some(*digest),
                    _ => None,
                };
                let content = match shader {
                    ShaderSource::Library(path) | ShaderSource::Imported(path, _) => {
                        let read = if expected.is_some() || crate::bundle::path(&path) {
                            wire::read_library_source
                        } else {
                            wire::read_source
                        };
                        let source = read(&path).map_err(|e| {
                            format!(
                                "Cannot read {}: {e}. Check the file and apply again.",
                                path.display()
                            )
                        })?;
                        if expected.is_some_and(|digest| blake3::hash(&source) != digest) {
                            return Err("Imported shader changed before Apply. Review the local file and try again.".into());
                        }
                        let origin = path.to_str().ok_or("Shader path must be UTF-8")?.to_owned();
                        if crate::bundle::path(&path) {
                            // The current wallpaper may still be recording. Keep
                            // its stop controls live across every snapshot sync.
                            let install =
                                self.save_while_watching(&gate, id, emit, true, move |dir, _| {
                                    store::snapshots::install_bundle(dir, &source)
                                        .map_err(|e| io::Error::other(e).into())
                                })?;
                            if let Some(reason) = install.revoked {
                                // No witness, profile mutation, or renderer trial
                                // has started. Never resume this interrupted Apply.
                                self.waiting = None;
                                return Err(format!("{reason} Bundle Apply cancelled."));
                            }
                            let snapshot = install
                                .result
                                .map_err(|_| "Bundle snapshot writer stopped unexpectedly.")?
                                .map_err(|e| format!("Cannot install bundle snapshot: {e}"))?;
                            store::PaperToyContent::Bundle { origin, snapshot }
                        } else {
                            store::PaperToyContent::Glsl {
                                shader_path: origin,
                                shader_source: String::from_utf8(source)
                                    .map_err(|e| e.to_string())?,
                            }
                        }
                    }
                    ShaderSource::Confirmed => {
                        let witness = self.read_witness(gate.directory())?;
                        let saved = self.read_checked_profile(witness)?;
                        let Some(saved) = saved.filter(|p| Some(p) == self.saved.as_ref()) else {
                            if witness.is_some() {
                                return Err(self.needs_inspection(
                                    "The saved wallpaper changed before applying settings",
                                ));
                            }
                            self.recovery = true;
                            self.retry = true;
                            return Err("The saved wallpaper changed. Retry to reload it before applying settings.".into());
                        };
                        let shader = wire::shader(&saved.profile)?;
                        shader.content.clone()
                    }
                };
                let profile = ConfirmedProfile {
                    selected_output: output,
                    render,
                    overrides,
                    engine: store::Engine::PaperToy {
                        content,
                        brightness,
                        audio: store::AudioSettings {
                            mode: audio,
                            recipe,
                            controls: audio_controls,
                        },
                    },
                };
                // The gate prepared the directory. Keep Retry draft-only until
                // an Apply has passed validation.
                self.defer_restore = false;
                self.waiting = None;
                self.submit(
                    &gate,
                    id,
                    Submission::Request(Candidate {
                        profile,
                        expected: self.saved.clone(),
                        restore: false,
                        initialize_draft: false,
                        apply_id: Some(id),
                    }),
                    emit,
                )
            }
        }
    }
    fn lost(&mut self, why: impl std::fmt::Display) -> String {
        self.microphone_prompt = None;
        self.renderer.take();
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
        let r = self.renderer.take().expect("owned renderer reported loss");
        // Never replay an interrupted trial. Retry reads whichever revision
        // actually made it to disk, even if loss interrupted FINALIZE.
        self.waiting = None;
        self.retry = true;
        Self::waiting_message(match &r {
            OwnedRenderer::PaperToy(r) => &r.output,
            OwnedRenderer::Pipes(r) => &r.output,
        })
    }
    fn control(&mut self, op: u8, id: u64, bytes: &[u8]) -> Result<u8, String> {
        self.check_quiet_transaction()?;
        let Some(OwnedRenderer::PaperToy(renderer)) = self.renderer.as_mut() else {
            return Err("Expected a PaperToy transaction".into());
        };
        let status = renderer.request(op, id, bytes, &mut self.quiet.guard(&self.dir));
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
        let c = match &submission {
            Submission::Request(c) | Submission::Confirmed(c) => c,
        };
        // A gain change used to be shader-only: even an invalid shader left the
        // confirmed wallpaper running. Keep that guarantee across replacement
        // by relaunching the saved snapshot, never the failed draft or origin.
        let epoch = self.quiet.epoch;
        let was_running = self.renderer.is_some();
        let changed_startup = self
            .renderer
            .as_ref()
            .and_then(OwnedRenderer::paper)
            .is_some_and(|r| {
                wire::shader(&c.profile).is_ok_and(|shader| {
                    r.brightness != shader.brightness || r.version != shader.version()
                })
            });
        let mut may_restore = true;
        match self.submit_once(gate, id, submission, emit, &mut may_restore) {
            Err(why)
                if changed_startup
                    && may_restore
                    && self.quiet.epoch == epoch
                    && self.renderer.is_none()
                    && !self.recovery
                    && !self.stop.load(Ordering::Acquire) =>
            {
                let result = self.restore(gate, id, true, false).unwrap_or_else(|e| e);
                Err(format!("Wallpaper change failed. {why} {result}"))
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
    fn save_while_watching<T: Send + 'static>(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        emit: &mut dyn FnMut(Report),
        installing_bundle: bool,
        write: impl FnOnce(&Path, &PlaybackGate) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<SaveSettlement<T>, String> {
        // Advertise the stop slot before the writer can enter a blocking call.
        // This is a progress update, not a confirmation of the saved profile.
        let pipes = matches!(self.renderer, Some(OwnedRenderer::Pipes(_)));
        let save_stop = self
            .renderer
            .as_ref()
            .filter(|r| installing_bundle || pipes || r.audio().uses_microphone())
            .map(|_| SaveStop::default());
        if let Some(stop) = &save_stop {
            let mut progress = self.report(
                id,
                if installing_bundle {
                    "Saving bundle snapshot…".into()
                } else if pipes {
                    "Saving 3D Pipes wallpaper…".into()
                } else {
                    "Microphone capture requested. Saving wallpaper…".into()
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
                self.renderer.take();
                // A blocked fsync cannot be cancelled by a thread. On shutdown
                // only, leave it to settle or die with the process. No more jobs
                // run here; the writer still holds the playback gate.
                return Err("Quitting; playback stopped.".into());
            }
            if let Some(quiet) = save_stop.as_ref().and_then(|stop| stop.take(closing)) {
                // Stop and reap before touching the filesystem, even if
                // publishing Quiet itself will fail or block.
                let microphone = self
                    .renderer
                    .take()
                    .is_some_and(|r| r.audio().uses_microphone());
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
            let loss = if quiet.is_none() && revoked.is_none() {
                self.renderer
                    .as_mut()
                    .map(|r| r.poll_output_lost(&mut self.quiet.guard(&self.dir)))
            } else {
                None
            };
            if let Some(text) = quiet.or_else(|| self.reconcile_quiet()) {
                revoked.get_or_insert_with(|| text.clone());
                emit(self.report(id, text, true));
            } else if revoked.is_none() {
                revoked = match loss {
                    Some(Ok(true)) => Some(self.output_lost()),
                    Some(Err(e)) => Some(self.lost(e)),
                    _ => None,
                };
                if save_stop.is_some()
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
        observe(true)?;
        Ok(SaveSettlement { result, revoked })
    }

    fn reconcile_stopped_save(&mut self, c: &Candidate, settlement: SaveSettlement<i64>) -> String {
        self.renderer.take();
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
                self.saved = actual;
                Some("Previous profile is unchanged.")
            }
            Ok(Some(actual))
                if Some(actual.revision) == candidate_revision && actual.profile == c.profile =>
            {
                self.saved = Some(actual);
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
    fn submit_once(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        submission: Submission,
        emit: &mut dyn FnMut(Report),
        may_restore: &mut bool,
    ) -> Result<String, String> {
        self.check_quiet_transaction()?;
        // Gate every renderer start, including automatic gain recovery, before
        // replacing a running child. Only the bare candidate can be parked.
        let c = match submission {
            Submission::Request(c) if matches!(&c.profile.engine,store::Engine::PaperToy{audio,..} if audio.mode.uses_microphone()) =>
            {
                self.microphone_prompt = Some((id, c));
                return Err(
                    "Open Settings to confirm microphone capture for this wallpaper.".into(),
                );
            }
            Submission::Request(c) | Submission::Confirmed(c) => c,
        };
        // Draft-only inspection does not hold this gate. Always inspect the
        // current witness under it again before giving a renderer any input.
        let previous_intent = self.read_witness(gate.directory())?;
        if previous_intent.is_some() && self.read_checked_profile(previous_intent)? != c.expected {
            return Err(
                self.needs_inspection("The saved wallpaper changed before starting playback")
            );
        }
        self.paused = false;
        let intent = if c.restore {
            None
        } else {
            Some(Intent::new(c.expected.as_ref(), &c.profile).map_err(|e| e.to_string())?)
        };
        let (title, trial, brightness) = if matches!(c.profile.engine, store::Engine::Pipes { .. })
        {
            let bin = self.pipes_bin.as_deref().ok_or(wire::UNSUPPORTED)?;
            let started = {
                let mut guard = self.quiet.guard(&self.dir);
                crate::pipes::PipesRenderer::start(bin, &c.profile, || {
                    if self.stop.load(Ordering::Acquire) {
                        return Err(io::Error::other("quitting"));
                    }
                    guard()
                })
            };
            self.check_quiet_transaction()?;
            match started {
                Ok(Some(r)) => self.renderer = Some(OwnedRenderer::Pipes(r)),
                result => {
                    let message = match result {
                        Ok(None) => Ok(Self::waiting_message(&c.profile.selected_output)),
                        Err(e) => Err(format!("Cannot start 3D Pipes: {e}. Retry when ready.")),
                        _ => unreachable!(),
                    };
                    self.retry = true;
                    self.waiting = Some(c);
                    return message;
                }
            }
            ("3D Pipes".to_owned(), false, store::FULL_BRIGHTNESS)
        } else {
            let shader = wire::shader(&c.profile)?;
            let title = name(Path::new(shader.shader_path));
            let bytes = shader
                .payload(&self.dir)
                .inspect_err(|_| self.retry = true)?;
            // Display and audio preferences are startup-only. Stop and reap our
            // previous child before launching its replacement, not two surfaces.
            let restart = c.restore
                || self
                    .renderer
                    .as_ref()
                    .and_then(OwnedRenderer::paper)
                    .is_some_and(|r| {
                        r.version != shader.version()
                            || r.output != c.profile.selected_output
                            || r.brightness != shader.brightness
                            || r.render != c.profile.render
                            || (c.profile.selected_output == DisplayTarget::All
                                && r.overrides != c.profile.overrides)
                            || r.audio != shader.audio
                            || r.recipe != shader.recipe
                            || r.audio_controls != shader.audio_controls
                    });
            if restart && matches!(self.renderer, Some(OwnedRenderer::PaperToy(_))) {
                self.renderer.take();
            }
            let trial = matches!(self.renderer, Some(OwnedRenderer::PaperToy(_)));
            if trial {
                match self.control(1, id, &bytes)? {
                    wire::SWAPPED => (),
                    wire::RESOURCE_LIMIT => return Err(wire::LIMIT_HINT.into()),
                    op @ (0x90 | 0x91 | 0x94) => {
                        let kind = match op {
                            0x90 => "compile",
                            0x91 => "link",
                            _ => "source",
                        };
                        return Err(format!(
                            "Shader {kind} error in {title}. Fix the shader and apply again. {}",
                            self.renderer
                                .as_ref()
                                .and_then(OwnedRenderer::paper)
                                .unwrap()
                                .detail()
                        ));
                    }
                    _ => return Err(self.lost("unexpected APPLY reply")),
                }
            } else {
                self.check_quiet_transaction()?;
                let started = Renderer::start(
                    &self.bin,
                    &self.runtime,
                    &c.profile,
                    &bytes,
                    self.stop.clone(),
                    &mut self.quiet.guard(&self.dir),
                );
                self.check_quiet_transaction()?;
                let (r, op) = started.map_err(|e| {
                    if self.renderer.is_some() {
                        format!("Cannot start PaperToy: {e}")
                    } else {
                        self.lost(e)
                    }
                })?;
                if matches!(op, wire::WAITING | wire::OUTPUT_LOST) {
                    let msg = Self::waiting_message(&c.profile.selected_output);
                    self.waiting = (op == wire::WAITING).then_some(c);
                    self.retry = true;
                    return Ok(msg);
                }
                if op != wire::READY {
                    let error = if op == wire::RESOURCE_LIMIT {
                        wire::LIMIT_HINT
                    } else {
                        "unexpected startup reply"
                    };
                    return Err(if self.renderer.is_some() {
                        error.into()
                    } else {
                        self.lost(error)
                    });
                }
                self.renderer = Some(OwnedRenderer::PaperToy(r));
            }
            (title.to_owned(), trial, shader.brightness)
        };
        self.check_quiet_transaction()?;
        self.retry = false;
        let gain = if brightness == store::FULL_BRIGHTNESS {
            String::new()
        } else {
            format!(" Brightness: {}%.", brightness)
        };
        if c.restore {
            if c.initialize_draft {
                self.restored_brightness = Some(brightness);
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
        let settlement = self.save_while_watching(gate, id, emit, false, move |dir, gate| {
            save_attempt(dir, gate, &candidate, intent)
        })?;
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
                self.saved = Some(SavedProfile {
                    revision,
                    profile: c.profile,
                });
                if trial {
                    if let Err(why) = self.decide(2, id, wire::FINALIZED) {
                        return Err(format!("Saved; playback unconfirmed. {why}"));
                    }
                }
                // Only a normal, definitive completion retires an existing
                // recovery witness; inspection and restore never do.
                if let Err(e) = intent.retire(gate.directory()) {
                    eprintln!("Papertoy: Could not retire playback recovery record: {e}");
                }
                self.confirmed_apply = c.apply_id;
                Ok(text)
            }
            Err(e) => {
                if trial {
                    self.decide(3, id, wire::ROLLED_BACK)?;
                } else {
                    self.renderer.take();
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
                self.retry = self.recovery || (!trial && self.saved.is_some());
                Err(format!(
                    "Could not save: {e}. {}{next}",
                    if trial {
                        "Previous wallpaper restored."
                    } else {
                        "Renderer stopped. No replacement is running."
                    }
                ))
            }
        }
    }
    fn report(&mut self, id: u64, text: String, quiet_event: bool) -> Report {
        let microphone_prompt = self.microphone_prompt.as_ref().and_then(|(token, c)| {
            let g = wire::shader(&c.profile).ok()?;
            Some((
                *token,
                g.audio,
                format!("{} on {}", g.shader_path, c.profile.selected_output.label()),
            ))
        });
        Report {
            save_progress: false,
            save_stop: None,
            microphone_prompt,
            running_audio: self.renderer.as_ref().map(OwnedRenderer::audio),
            restored_pipes: self.restored_pipes.take(),
            id,
            text,
            restored_bundle: self.restored.as_ref().and_then(|_| {
                match &self.saved.as_ref()?.profile.engine {
                    store::Engine::PaperToy {
                        content: store::PaperToyContent::Bundle { snapshot, .. },
                        ..
                    } => Some(snapshot.clone()),
                    _ => None,
                }
            }),
            restored: self.restored.take(),
            restored_brightness: self.restored_brightness.take(),
            confirmed_apply: self.confirmed_apply.take(),
            waiting_apply: self
                .waiting
                .as_ref()
                .or_else(|| self.microphone_prompt.as_ref().map(|(_, c)| c))
                .and_then(|c| c.apply_id),
            retry: self.retry,
            playback: if self.renderer.is_some() {
                Playback::Running
            } else if self.paused {
                Playback::Paused
            } else {
                Playback::Idle
            },
            quiet: self.quiet(),
            quiet_epoch: self.quiet.epoch,
            quiet_event,
            screensaver: false,
            screensaver_enabled: None,
        }
    }
    pub fn run(mut self, inbox: Receiver<Job>, mut emit: impl FnMut(Report)) {
        let mut id = 0;
        while !self.stop.load(Ordering::Acquire) {
            let text = match inbox.recv_timeout(QUIET_POLL) {
                Ok(Job(
                    _,
                    action @ (Action::UseAsScreensaver(_) | Action::PipesScreensaver(_)),
                    _,
                )) => {
                    // A save has its own status and must not retag unsolicited
                    // renderer events as replies to the screensaver action.
                    if let Some(text) = self.refresh_quiet() {
                        emit(self.report(id, text, true));
                    }
                    let text = match action {
                        Action::UseAsScreensaver(path) => save_screensaver(&self.dir, &path),
                        Action::PipesScreensaver(engine) => {
                            screensaver::save_pipes(&self.dir, &engine)
                        }
                        _ => unreachable!(),
                    }
                    .unwrap_or_else(|e| e);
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
                    self.work_reporting(job, &mut emit).unwrap_or_else(|e| e)
                }
                Err(RecvTimeoutError::Timeout) => {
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
                    let loss = self
                        .renderer
                        .as_mut()
                        .map(|r| r.poll_output_lost(&mut self.quiet.guard(&self.dir)));
                    if let Some(text) = self.reconcile_quiet() {
                        emit(self.report(id, text, true));
                        continue;
                    }
                    match loss {
                        Some(Ok(true)) => self.output_lost(),
                        Some(Err(e)) => self.lost(e),
                        _ => continue,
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
    }
}
