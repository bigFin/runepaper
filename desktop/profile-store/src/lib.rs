//! Last-confirmed launcher state. See the README for the Linux filesystem contract.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::path::Path;
use tempfile::NamedTempFile;
use thiserror::Error;

mod drop;
pub use drop::*;
pub mod snapshots;
pub use snapshots::{SnapshotError, install_bundle, load_bundle, verify_bundle};

pub const PROFILE_FILENAME: &str = "launcher.toml";
pub const MAX_BUNDLE_BYTES: u64 = 80 * 1024 * 1024;
pub const MAX_SHADER_SOURCE_BYTES: usize = 1024 * 1024;
pub const MAX_IDENTIFIER_BYTES: usize = 4096;
// Includes headroom for TOML escaping. Bound reads before allocating for unknown files.
pub const MAX_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;

pub const FULL_BRIGHTNESS: u8 = 100;
fn full_brightness() -> u8 {
    FULL_BRIGHTNESS
}
fn is_full_brightness(value: &u8) -> bool {
    *value == FULL_BRIGHTNESS
}
pub fn validate_brightness(value: u8) -> Result<(), &'static str> {
    if value > FULL_BRIGHTNESS {
        Err("Enter a whole brightness percentage from 0 to 100.")
    } else {
        Ok(())
    }
}

/// Unset preferences inherit from lower layers. These are launcher limits,
/// not a claim about every GPU's allocation capabilities.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RenderPreferences {
    pub resolution: Option<[u32; 2]>,
    /// Whole percent of each output's native dimensions. With no fixed size,
    /// None inherits (native at base scope); Some(100) explicitly selects native.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_scale_percent: Option<u8>,
    pub fps_cap: Option<u32>,
}
/// Sparse assignments keyed by literal Wayland output name. An absent field
/// inherits the global preference, not native resolution/display rate.
pub type OutputOverrides = std::collections::BTreeMap<String, RenderPreferences>;

pub fn validate_overrides(overrides: &OutputOverrides) -> Result<(), &'static str> {
    for (name, prefs) in overrides {
        prefs.validate_override(name)?;
    }
    Ok(())
}

impl RenderPreferences {
    pub fn validate_override(&self, name: &str) -> Result<(), &'static str> {
        if name.trim().is_empty()
            || name.len() > MAX_IDENTIFIER_BYTES
            || name.chars().any(char::is_control)
        {
            return Err(
                "A render override requires a literal output name without control characters.",
            );
        }
        if self.is_default() {
            return Err("An override needs a render size or FPS cap.");
        }
        self.validate()
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        if let Some(percent) = self.render_scale_percent {
            if self.resolution.is_some() {
                return Err("Choose either a fixed render size or a render scale.");
            }
            if !(25..=100).contains(&percent) {
                return Err("Render scale must be a whole percentage from 25 to 100.");
            }
        }
        if let Some([w, h]) = self.resolution
            && (!(1..=8192).contains(&w) || !(1..=8192).contains(&h) || w * h > 33_177_600)
        {
            return Err(
                "Render size must be 1–8192 pixels per side, at most 7680×4320 pixels total.",
            );
        }
        if self.fps_cap.is_some_and(|v| !(1..=360).contains(&v)) {
            return Err("FPS cap must be a whole number from 1 to 360.");
        }
        Ok(())
    }
}

/// Launch intent, not a measurement of stream availability.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioMode {
    #[default]
    Off,
    SystemPlayback,
    Microphone,
    SystemAndMicrophone,
}
impl AudioMode {
    pub fn uses_microphone(self) -> bool {
        matches!(self, Self::Microphone | Self::SystemAndMicrophone)
    }
    fn is_off(&self) -> bool {
        *self == Self::Off
    }
}

/// Built-in rendering intent. Never interpret IDs as paths or shader source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioRecipe {
    #[default]
    ShaderOnly,
    SoftGlow,
    PulseZoom,
    HeatShift,
    ImpactFlash,
    ShockRing,
}
impl AudioRecipe {
    fn is_shader_only(&self) -> bool {
        *self == Self::ShaderOnly
    }
    pub fn validate(self, mode: AudioMode) -> Result<(), &'static str> {
        if self != Self::ShaderOnly && mode == AudioMode::Off {
            return Err(if self == Self::SoftGlow {
                "Soft Glow requires enabled audio."
            } else {
                "Playback effects require enabled audio."
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioVisualStyle {
    #[default]
    Blend,
    Pulse,
    Drift,
    Strobe,
    Heat,
}

impl AudioVisualStyle {
    fn is_blend(&self) -> bool {
        *self == Self::Blend
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioControls {
    pub time_reactive: bool,
    pub time_strength_percent: u16,
    pub visual_reactive: bool,
    pub visual_strength_percent: u16,
    pub recipe_strength_percent: u8,
    #[serde(default, skip_serializing_if = "AudioVisualStyle::is_blend")]
    pub visual_style: AudioVisualStyle,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bind_audio_channel0: bool,
}

impl Default for AudioControls {
    fn default() -> Self {
        Self {
            time_reactive: false,
            time_strength_percent: 135,
            visual_reactive: false,
            visual_strength_percent: 100,
            recipe_strength_percent: 70,
            visual_style: AudioVisualStyle::Blend,
            bind_audio_channel0: false,
        }
    }
}

impl AudioControls {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate_strengths(self) -> Result<(), &'static str> {
        if self.time_strength_percent > 1000 || self.visual_strength_percent > 1000 {
            return Err("Time and visual strengths must be between 0 and 1000%.");
        }
        if self.recipe_strength_percent > 100 {
            return Err("Playback effect strength must be between 0 and 100%.");
        }
        Ok(())
    }

    pub fn validate(self, audio: AudioMode, recipe: AudioRecipe) -> Result<(), &'static str> {
        recipe.validate(audio)?;
        self.validate_strengths()?;
        if audio == AudioMode::Off && !self.is_default() {
            return Err("Audio controls require enabled audio.");
        }
        if recipe == AudioRecipe::ShaderOnly
            && self.recipe_strength_percent != Self::default().recipe_strength_percent
        {
            return Err("Custom effect strength requires a playback effect.");
        }
        if !self.visual_reactive && self.visual_style != AudioVisualStyle::Blend {
            return Err("A custom visual style requires visual audio response.");
        }
        Ok(())
    }
}

/// A string always denotes one literal connector, even if its name is "all".
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum DisplayTarget {
    Named(String),
    #[serde(with = "all_policy")]
    All,
}

// A policy table leaves every v1 named profile in its original shape.
mod all_policy {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize, Serialize)]
    #[serde(tag = "policy", rename_all = "lowercase", deny_unknown_fields)]
    enum Policy {
        All {},
    }

    pub fn serialize<S: Serializer>(serializer: S) -> Result<S::Ok, S::Error> {
        Policy::All {}.serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
        Policy::deserialize(deserializer).map(|Policy::All {}| ())
    }
}

impl DisplayTarget {
    pub fn label(&self) -> &str {
        match self {
            Self::Named(name) => name,
            Self::All => "All Displays",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProfileV1 {
    pub shader_path: String,
    /// Exact UTF-8 submitted to the renderer; `shader_path` is provenance only.
    pub shader_source: String,
    pub selected_output: DisplayTarget,
    #[serde(
        default = "full_brightness",
        skip_serializing_if = "is_full_brightness"
    )]
    pub brightness: u8,
    #[serde(
        default,
        deserialize_with = "legacy_audio",
        skip_serializing_if = "AudioMode::is_off"
    )]
    pub audio: AudioMode,
    #[serde(default, skip_serializing_if = "AudioRecipe::is_shader_only")]
    pub recipe: AudioRecipe,
    #[serde(default, skip_serializing_if = "AudioControls::is_default")]
    pub audio_controls: AudioControls,
    #[serde(default, skip_serializing_if = "RenderPreferences::is_default")]
    pub render: RenderPreferences,
    #[serde(default, skip_serializing_if = "OutputOverrides::is_empty")]
    pub overrides: OutputOverrides,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedProfile {
    pub revision: i64,
    pub profile: ConfirmedProfile,
}

fn legacy_audio<'de, D: serde::Deserializer<'de>>(d: D) -> Result<AudioMode, D::Error> {
    match AudioMode::deserialize(d)? {
        mode @ (AudioMode::Off | AudioMode::SystemPlayback) => Ok(mode),
        _ => Err(serde::de::Error::custom("unsupported v1 audio mode")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedProfile {
    pub selected_output: DisplayTarget,
    #[serde(default, skip_serializing_if = "RenderPreferences::is_default")]
    pub render: RenderPreferences,
    #[serde(default, skip_serializing_if = "OutputOverrides::is_empty")]
    pub overrides: OutputOverrides,
    pub engine: Engine,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Engine {
    PaperToy {
        content: PaperToyContent,
        brightness: u8,
        audio: AudioSettings,
    },
    Drop {
        #[serde(default)]
        settings: DropSettings,
    },
    Pipes {
        theme: PipesTheme,
        joints: PipesJoints,
        #[serde(
            default,
            with = "decimal_seed",
            skip_serializing_if = "Option::is_none"
        )]
        seed: Option<u64>,
    },
}

mod decimal_seed {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(seed: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
        match seed {
            Some(value) => s.collect_str(value),
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
        let text = String::deserialize(d)?;
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(D::Error::custom("expected unsigned decimal seed"));
        }
        text.parse().map(Some).map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PaperToyContent {
    Glsl {
        shader_path: String,
        shader_source: String,
    },
    Bundle {
        origin: String,
        snapshot: BundleRef,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BundleRef {
    pub blake3: String,
    pub bytes: u64,
}
impl BundleRef {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.blake3.len() != 64
            || !self
                .blake3
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("expected a 64-character lowercase BLAKE3 digest");
        }
        if !(1..=MAX_BUNDLE_BYTES).contains(&self.bytes) {
            return Err("bundle size must be between 1 byte and 80 MiB");
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSettings {
    pub mode: AudioMode,
    pub recipe: AudioRecipe,
    pub controls: AudioControls,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipesTheme {
    Classic,
    Jade,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipesJoints {
    Classic,
    Mixed,
}

impl From<ProfileV1> for ConfirmedProfile {
    fn from(p: ProfileV1) -> Self {
        Self {
            selected_output: p.selected_output,
            render: p.render,
            overrides: p.overrides,
            engine: Engine::PaperToy {
                content: PaperToyContent::Glsl {
                    shader_path: p.shader_path,
                    shader_source: p.shader_source,
                },
                brightness: p.brightness,
                audio: AudioSettings {
                    mode: p.audio,
                    recipe: p.recipe,
                    controls: p.audio_controls,
                },
            },
        }
    }
}

/// Borrow the engine fields supported by a v1 launcher without copying GLSL.
pub struct LegacyGlsl<'a> {
    pub shader_path: &'a str,
    pub shader_source: &'a str,
    pub brightness: u8,
    pub audio: AudioMode,
    pub recipe: AudioRecipe,
    pub audio_controls: AudioControls,
}
impl ConfirmedProfile {
    pub fn legacy_glsl(&self) -> Option<LegacyGlsl<'_>> {
        self.glsl().filter(|g| {
            !g.audio.uses_microphone()
                && matches!(g.recipe, AudioRecipe::ShaderOnly | AudioRecipe::SoftGlow)
                && g.audio_controls.visual_style == AudioVisualStyle::Blend
                && !g.audio_controls.bind_audio_channel0
        })
    }
    /// Borrow standalone GLSL, including v2 capture intent.
    pub fn glsl(&self) -> Option<LegacyGlsl<'_>> {
        let Engine::PaperToy {
            content:
                PaperToyContent::Glsl {
                    shader_path,
                    shader_source,
                },
            brightness,
            audio,
        } = &self.engine
        else {
            return None;
        };
        Some(LegacyGlsl {
            shader_path,
            shader_source,
            brightness: *brightness,
            audio: audio.mode,
            recipe: audio.recipe,
            audio_controls: audio.controls,
        })
    }
    fn to_v1(&self) -> Option<ProfileV1> {
        let g = self.legacy_glsl()?;
        Some(ProfileV1 {
            shader_path: g.shader_path.into(),
            shader_source: g.shader_source.into(),
            selected_output: self.selected_output.clone(),
            render: self.render,
            overrides: self.overrides.clone(),
            brightness: g.brightness,
            audio: g.audio,
            recipe: g.recipe,
            audio_controls: g.audio_controls,
        })
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        if let DisplayTarget::Named(name) = &self.selected_output
            && (name.len() > MAX_IDENTIFIER_BYTES || name.trim().is_empty() || name.contains('\0'))
        {
            return Err(
                "selected_output must name one output without NUL in at most 4096 UTF-8 bytes",
            );
        }
        match &self.engine {
            Engine::Drop { settings } => {
                settings.validate()?;
                if self.render.resolution.is_some()
                    || self.render.render_scale_percent.is_some()
                    || !self.overrides.is_empty()
                    || self.render.fps_cap.is_some_and(|fps| fps > 240)
                {
                    return Err("MilkDrop supports display selection and a 1–240 FPS cap only.");
                }
            }
            Engine::Pipes { .. } => {
                if self.render.resolution.is_some()
                    || self.render.render_scale_percent.is_some()
                    || !self.overrides.is_empty()
                {
                    return Err("3D Pipes supports display selection and an FPS cap only.");
                }
            }
            Engine::PaperToy {
                content,
                brightness,
                audio,
            } => {
                validate_brightness(*brightness)?;
                audio.controls.validate(audio.mode, audio.recipe)?;
                match content {
                    PaperToyContent::Glsl {
                        shader_path,
                        shader_source,
                    } => {
                        if shader_source.is_empty()
                            || shader_source.len() > MAX_SHADER_SOURCE_BYTES
                            || shader_source.contains('\0')
                        {
                            return Err(
                                "shader_source must contain 1 to 1048576 UTF-8 bytes without NUL",
                            );
                        }
                        if shader_path.len() > MAX_IDENTIFIER_BYTES
                            || !Path::new(shader_path).is_absolute()
                            || shader_path.contains('\0')
                        {
                            return Err(
                                "shader_path must be an absolute path without NUL in at most 4096 UTF-8 bytes",
                            );
                        }
                    }
                    PaperToyContent::Bundle { origin, snapshot } => {
                        snapshot.validate()?;
                        let view = origin
                            .strip_prefix("https://www.shadertoy.com/view/")
                            .is_some_and(|id| {
                                id.len() == 6 && id.bytes().all(|b| b.is_ascii_alphanumeric())
                            });
                        if origin.len() > MAX_IDENTIFIER_BYTES
                            || origin.contains('\0')
                            || !(Path::new(origin).is_absolute() || view)
                        {
                            return Err(
                                "bundle origin must be an absolute path or a Shadertoy view URL without NUL in at most 4096 UTF-8 bytes",
                            );
                        }
                    }
                }
            }
        }
        self.render.validate()?;
        validate_overrides(&self.overrides)
    }
}

#[derive(Deserialize)]
struct Header {
    version: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DocumentV1 {
    version: i64,
    revision: i64,
    last_confirmed: ProfileV1,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DocumentV2<T> {
    version: i64,
    revision: i64,
    last_confirmed: T,
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("profile directory is busy; retry later")]
    Busy,
    #[error(
        "launcher profile record changed (expected revision {expected:?}, found {actual:?}); file preserved"
    )]
    Conflict {
        expected: Option<i64>,
        actual: Option<i64>,
    },
    #[error("launcher profile revision exhausted; file preserved")]
    RevisionExhausted,
    #[error("existing launcher profile needs recovery: {0}")]
    Corrupt(String),
    #[error("unsupported launcher profile version {0}; file preserved")]
    UnsupportedVersion(i64),
    #[error("invalid confirmed profile: {0}")]
    InvalidCandidate(String),
    #[error("profile I/O failed; no replacement made: {0}")]
    Io(#[from] io::Error),
    /// The new document is already visible. Do not report a rollback or blindly retry.
    #[error("profile was replaced, but syncing its directory failed: {0}")]
    DurabilityUncertain(#[source] io::Error),
}

struct DirectoryLock(File);

impl DirectoryLock {
    fn acquire(
        dir: &Path,
        try_lock: fn(&File) -> Result<(), TryLockError>,
    ) -> Result<Self, StoreError> {
        let file = File::open(dir)?;
        try_lock(&file).map_err(|err| match err {
            TryLockError::WouldBlock => StoreError::Busy,
            TryLockError::Error(e) => StoreError::Io(e),
        })?;
        Ok(Self(file))
    }
}

impl Drop for DirectoryLock {
    fn drop(&mut self) {
        // Close alone can leave a forked child's copy holding the lock until exec.
        let _ = self.0.unlock();
    }
}

/// Read from an existing, stable, caller-owned directory; `None` means no document yet.
pub fn load(dir: &Path) -> Result<Option<SavedProfile>, StoreError> {
    let dir = std::path::absolute(dir)?;
    let _lock = DirectoryLock::acquire(&dir, File::try_lock_shared)?;
    read_locked(&dir.join(PROFILE_FILENAME))
}

fn read_locked(path: &Path) -> Result<Option<SavedProfile>, StoreError> {
    // A dangling symlink is not a missing document. Never follow it or replace it.
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
        Ok(metadata) if !metadata.is_file() => {
            return Err(StoreError::Corrupt("not a regular file".into()));
        }
        Ok(_) => (),
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let corrupt = |reason: &str| StoreError::Corrupt(reason.to_owned());
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(corrupt("file exceeds 8 MiB"));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| corrupt("not UTF-8"))?;
    let version = toml::from_str::<Header>(text)
        .map_err(|e| corrupt(&e.to_string()))?
        .version;
    let (revision, profile) = match version {
        1 => {
            let doc: DocumentV1 = toml::from_str(text).map_err(|e| corrupt(&e.to_string()))?;
            let profile = ConfirmedProfile::from(doc.last_confirmed);
            if profile.legacy_glsl().is_none() {
                return Err(corrupt("unsupported v1 audio settings"));
            }
            (doc.revision, profile)
        }
        2 => {
            let doc: DocumentV2<ConfirmedProfile> =
                toml::from_str(text).map_err(|e| corrupt(&e.to_string()))?;
            (doc.revision, doc.last_confirmed)
        }
        _ => return Err(StoreError::UnsupportedVersion(version)),
    };
    if revision <= 0 {
        return Err(corrupt("revision must be positive"));
    }
    profile.validate().map_err(corrupt)?;
    Ok(Some(SavedProfile { revision, profile }))
}

/// Replace `launcher.toml` only after checking its current contents under the writer lock.
/// Supply the full record observed before this confirmation (`None` for absent), not a fresh read.
/// Equality includes the revision and all decoded fields, including exact shader source bytes.
/// The caller must already have confirmed the exact candidate on the selected output.
/// Returns the newly persisted revision after both syncs succeed.
pub fn save_confirmed(
    dir: &Path,
    expected: Option<&SavedProfile>,
    profile: &ConfirmedProfile,
) -> Result<i64, StoreError> {
    save_impl(dir, expected, profile, || Ok(()), File::sync_all)
}

/// One-shot test gate at the actual write boundary, scoped to a fixture profile.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub mod test_hooks {
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    type Hook = Box<dyn FnOnce() -> io::Result<()> + Send>;
    static BEFORE_REPLACE: LazyLock<Mutex<HashMap<PathBuf, Hook>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    #[must_use]
    pub struct Registration(PathBuf);

    impl Drop for Registration {
        fn drop(&mut self) {
            BEFORE_REPLACE.lock().unwrap().remove(&self.0);
        }
    }

    pub fn before_next_replace(
        dir: &Path,
        hook: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> Registration {
        let dir = std::path::absolute(dir).unwrap();
        let replaced = BEFORE_REPLACE
            .lock()
            .unwrap()
            .insert(dir.clone(), Box::new(hook));
        assert!(replaced.is_none());
        Registration(dir)
    }

    pub(super) fn run_before_replace(dir: &Path) -> io::Result<()> {
        let hook = BEFORE_REPLACE.lock().unwrap().remove(dir);
        hook.map_or(Ok(()), |run| run())
    }
}

fn save_impl(
    dir: &Path,
    expected: Option<&SavedProfile>,
    profile: &ConfirmedProfile,
    before_replace: impl FnOnce() -> io::Result<()>,
    sync_directory: impl FnOnce(&File) -> io::Result<()>,
) -> Result<i64, StoreError> {
    let dir = std::path::absolute(dir)?;
    let lock = DirectoryLock::acquire(&dir, File::try_lock)?;
    let path = dir.join(PROFILE_FILENAME);
    let actual = read_locked(&path)?;
    if actual.as_ref() != expected {
        return Err(StoreError::Conflict {
            expected: expected.map(|s| s.revision),
            actual: actual.as_ref().map(|s| s.revision),
        });
    }
    let revision = actual
        .map(|s| s.revision)
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(StoreError::RevisionExhausted)?;
    profile
        .validate()
        .map_err(|e| StoreError::InvalidCandidate(e.into()))?;
    let text = match profile.to_v1() {
        Some(last_confirmed) => toml::to_string(&DocumentV1 {
            version: 1,
            revision,
            last_confirmed,
        }),
        None => toml::to_string(&DocumentV2 {
            version: 2,
            revision,
            last_confirmed: profile,
        }),
    }
    .map_err(|e| StoreError::InvalidCandidate(e.to_string()))?;
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(StoreError::InvalidCandidate(
            "document exceeds 8 MiB".into(),
        ));
    }
    let mut staging = NamedTempFile::with_prefix_in(".launcher-", &dir)?;
    staging.write_all(text.as_bytes())?;
    staging.as_file().sync_all()?;
    #[cfg(feature = "test-hooks")]
    test_hooks::run_before_replace(&dir)?;
    before_replace()?;
    staging.persist(path).map_err(|e| e.error)?;
    sync_directory(&lock.0).map_err(StoreError::DurabilityUncertain)?;
    Ok(revision)
}

#[cfg(test)]
mod tests;
