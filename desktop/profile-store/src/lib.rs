//! Last-confirmed launcher state. See the README for the Linux filesystem contract.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::path::Path;
use tempfile::NamedTempFile;
use thiserror::Error;

mod drop;
pub use drop::*;
mod paperx;
pub use paperx::*;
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

pub const DEFAULT_BEAT_CLOCK_PORT: u16 = 41920;
pub const MIN_BEAT_CLOCK_PORT: u16 = 1024;

/// Optional loopback UDP `PAPERBEAT/1` beat-clock receiver settings.
/// Does not open PipeWire streams or require microphone consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BeatClockSettings {
    pub enabled: bool,
    pub port: u16,
}

impl Default for BeatClockSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_BEAT_CLOCK_PORT,
        }
    }
}

impl BeatClockSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn active_port(self) -> Option<u16> {
        self.enabled.then_some(self.port)
    }

    pub fn validate(self) -> Result<(), &'static str> {
        if self.port < MIN_BEAT_CLOCK_PORT {
            return Err("Beat clock port must be a whole number from 1024 to 65535.");
        }
        Ok(())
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
}
impl AudioRecipe {
    pub fn wire_id(self) -> u8 {
        match self {
            Self::ShaderOnly => 0,
            Self::SoftGlow => 1,
            Self::PulseZoom => 2,
            Self::HeatShift => 3,
            Self::ImpactFlash => 4,
            Self::ShockRing => 5,
            Self::PrismBloom => 6,
            Self::BassRipple => 7,
            Self::KaleidoPulse => 8,
            Self::FilmGrain => 9,
            Self::RadialBlur => 10,
            Self::VignettePulse => 11,
            Self::ScanlineSync => 12,
            Self::ChromaSplit => 13,
            Self::ZoomTwist => 14,
            Self::VelvetPulse => 15,
            Self::HorizonSway => 16,
        }
    }
    pub fn new_recipe_strength(self) -> Option<u8> {
        match self {
            Self::PrismBloom | Self::BassRipple => Some(65),
            Self::KaleidoPulse => Some(60),
            Self::FilmGrain => Some(55),
            Self::RadialBlur => Some(60),
            Self::VignettePulse
            | Self::ChromaSplit
            | Self::ZoomTwist
            | Self::VelvetPulse
            | Self::HorizonSway => Some(70),
            Self::ScanlineSync => Some(65),
            _ => None,
        }
    }
    fn is_shader_only(&self) -> bool {
        *self == Self::ShaderOnly
    }
    pub fn validate(self, mode: AudioMode) -> Result<(), &'static str> {
        self.validate_with_beat_clock(mode, BeatClockSettings::default())
    }
    pub fn validate_with_beat_clock(
        self,
        mode: AudioMode,
        beat_clock: BeatClockSettings,
    ) -> Result<(), &'static str> {
        if self != Self::ShaderOnly && mode == AudioMode::Off && !beat_clock.enabled {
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
    Aurora,
    Liquid,
    Prism,
    Vortex,
}

impl AudioVisualStyle {
    pub fn wire_id(self) -> u8 {
        match self {
            Self::Blend => 0,
            Self::Pulse => 1,
            Self::Drift => 2,
            Self::Strobe => 3,
            Self::Heat => 4,
            Self::Aurora => 5,
            Self::Liquid => 6,
            Self::Prism => 7,
            Self::Vortex => 8,
        }
    }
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
        self.validate_with_beat_clock(audio, recipe, BeatClockSettings::default())
    }

    pub fn validate_with_beat_clock(
        self,
        audio: AudioMode,
        recipe: AudioRecipe,
        beat_clock: BeatClockSettings,
    ) -> Result<(), &'static str> {
        beat_clock.validate()?;
        recipe.validate_with_beat_clock(audio, beat_clock)?;
        self.validate_strengths()?;
        let reactive = audio != AudioMode::Off || beat_clock.enabled;
        if !reactive && !self.is_default() {
            return Err("Audio controls require enabled audio.");
        }
        if audio == AudioMode::Off && self.bind_audio_channel0 {
            return Err("Channel 0 audio binding requires enabled audio capture.");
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
    pub profile: WallpaperProfile,
    pub playlist: Option<Playlist>,
    v3: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaylistSource {
    #[default]
    Favorites,
    Scenes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Playlist {
    pub enabled: bool,
    pub source: PlaylistSource,
    #[serde(deserialize_with = "playlist_minutes")]
    pub interval_minutes: u32,
}

fn playlist_minutes<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    Ok(i64::deserialize(d)?.clamp(1, 1440) as u32)
}

impl Default for Playlist {
    fn default() -> Self {
        Self {
            enabled: false,
            source: PlaylistSource::Favorites,
            interval_minutes: 15,
        }
    }
}

impl SavedProfile {
    /// Describe the record the writer will publish. Keep v3 once adopted,
    /// including an explicit transition back to the shared policy.
    pub fn for_save(revision: i64, profile: WallpaperProfile, prior: Option<&Self>) -> Self {
        let v3 = matches!(profile, WallpaperProfile::Independent { .. })
            || (matches!(profile, WallpaperProfile::Shared(_)) && prior.is_some_and(Self::is_v3));
        Self {
            revision,
            profile,
            playlist: prior.and_then(|p| p.playlist),
            v3,
        }
    }

    pub fn is_v3(&self) -> bool {
        self.v3
    }
}

/// A launcher record, as distinct from the specification for one child.
// Direct Serde snapshots are for auxiliary stores. The launcher still uses
// DocumentV2 and the explicit versioned encoders/decoders below.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(
    tag = "policy",
    content = "snapshot",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum WallpaperProfile {
    Shared(ConfirmedProfile),
    Independent {
        assignments: BTreeMap<String, Assignment>,
        overrides: OutputOverrides,
    },
    /// A v1/v2 single-output record. Retain its exact legacy selection and
    /// preferences for compatibility with existing playback witnesses.
    LegacyNamed(ConfirmedProfile),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    #[serde(default)]
    pub render: RenderPreferences,
    pub engine: Engine,
}

impl Assignment {
    pub fn launch(&self, output: &str) -> ConfirmedProfile {
        ConfirmedProfile {
            selected_output: DisplayTarget::Named(output.into()),
            render: self.render,
            overrides: OutputOverrides::new(),
            engine: self.engine.clone(),
        }
    }
}

impl From<ConfirmedProfile> for WallpaperProfile {
    fn from(profile: ConfirmedProfile) -> Self {
        match profile.selected_output {
            DisplayTarget::All => Self::Shared(profile),
            DisplayTarget::Named(_) => Self::LegacyNamed(profile),
        }
    }
}

impl PartialEq<ConfirmedProfile> for WallpaperProfile {
    fn eq(&self, other: &ConfirmedProfile) -> bool {
        self.single() == Some(other)
    }
}

pub fn valid_output(s: &str) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.len() <= MAX_IDENTIFIER_BYTES
        && !s.starts_with('-')
        && !s.contains([',', '='])
        && !s.chars().any(char::is_control)
}

pub fn validate_audio_app(mode: AudioMode, app: Option<&str>) -> Result<(), &'static str> {
    if let Some(name) = app {
        if mode != AudioMode::SystemPlayback {
            return Err("An audio app requires System playback capture.");
        }
        if name.len() > 128
            || name.trim().is_empty()
            || name.bytes().any(|b| b.is_ascii_control())
            || name.starts_with(char::is_control)
            || name.ends_with(char::is_control)
        {
            return Err("Enter an app name of 1 to 128 UTF-8 bytes without control characters.");
        }
    }
    Ok(())
}

impl Engine {
    pub fn audio_app(&self) -> Option<&str> {
        match self {
            Self::PaperToy { audio, .. } => audio.audio_app.as_deref(),
            Self::Pipes { audio_app, .. } => audio_app.as_deref(),
            Self::Drop { settings } => settings.audio_app.as_deref(),
            Self::PaperX { settings } => settings.audio_app.as_deref(),
        }
    }

    pub fn uses_audio(&self) -> bool {
        self.audio_mode() != AudioMode::Off
    }
    pub fn audio_mode(&self) -> AudioMode {
        match self {
            Self::PaperToy { audio, .. } => audio.mode,
            Self::Drop { settings } => settings.audio,
            Self::Pipes { audio, .. } => *audio,
            Self::PaperX { settings } => settings.audio_mode,
        }
    }

    pub fn disable_audio(&mut self) {
        match self {
            Self::PaperToy { audio, .. } => {
                if audio.beat_clock.enabled {
                    audio.mode = AudioMode::Off;
                    audio.audio_app = None;
                    audio.controls.bind_audio_channel0 = false;
                } else {
                    *audio = AudioSettings {
                        beat_clock: audio.beat_clock,
                        ..AudioSettings::default()
                    };
                }
            }
            Self::Drop { settings } => {
                settings.audio = AudioMode::Off;
                settings.audio_app = None;
                if !settings.beat_clock.enabled {
                    settings.hardcut = DropHardcut::Off;
                }
            }
            Self::Pipes {
                audio, audio_app, ..
            } => {
                *audio = AudioMode::Off;
                *audio_app = None;
            }
            Self::PaperX { settings } => {
                settings.audio_mode = AudioMode::Off;
                settings.audio_app = None;
            }
        }
    }

    pub fn beat_clock_port(&self) -> Option<u16> {
        match self {
            Self::PaperToy { audio, .. } => audio.beat_clock.active_port(),
            Self::Drop { settings } => settings.beat_clock.active_port(),
            Self::Pipes { beat_clock, .. } => beat_clock.active_port(),
            Self::PaperX { settings } => settings.beat_clock_port(),
        }
    }

    pub fn disable_beat_clock(&mut self) {
        match self {
            Self::PaperToy { audio, .. } => audio.beat_clock.enabled = false,
            Self::Drop { settings } => {
                settings.beat_clock.enabled = false;
                if matches!(settings.cycle, DropCycle::Bars(_)) {
                    settings.cycle = DropCycle::Legacy;
                }
            }
            Self::Pipes { beat_clock, .. } => beat_clock.enabled = false,
            Self::PaperX { settings } => {
                settings.beat_clock.enabled = false;
                if matches!(settings.rotation, PaperXRotation::BeatBars { .. }) {
                    settings.rotation = PaperXRotation::Fixed;
                }
            }
        }
        if !self.uses_audio() {
            self.disable_audio();
        }
    }
}

impl WallpaperProfile {
    pub fn glsl(&self) -> Option<LegacyGlsl<'_>> {
        self.single()?.glsl()
    }

    pub fn legacy_glsl(&self) -> Option<LegacyGlsl<'_>> {
        self.single()?.legacy_glsl()
    }

    pub fn single(&self) -> Option<&ConfirmedProfile> {
        match self {
            Self::Shared(p) | Self::LegacyNamed(p) => Some(p),
            Self::Independent { .. } => None,
        }
    }

    pub fn single_mut(&mut self) -> Option<&mut ConfirmedProfile> {
        match self {
            Self::Shared(p) | Self::LegacyNamed(p) => Some(p),
            Self::Independent { .. } => None,
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Shared(profile) if profile.selected_output == DisplayTarget::All => {
                profile.validate()
            }
            Self::LegacyNamed(profile)
                if matches!(profile.selected_output, DisplayTarget::Named(_)) =>
            {
                profile.validate()
            }
            Self::Shared(_) | Self::LegacyNamed(_) => {
                Err("Wallpaper policy does not match its output.")
            }
            Self::Independent {
                assignments,
                overrides,
            } => {
                if assignments.is_empty() {
                    return Err("Assign a wallpaper to at least one monitor.");
                }
                if assignments
                    .values()
                    .filter(|a| a.engine.uses_audio())
                    .count()
                    > 1
                {
                    return Err("Only one monitor can capture audio.");
                }
                // These are retained editor preferences, not launch inputs.
                // Old documents allowed more spellings for override keys.
                validate_overrides(overrides)?;
                let mut ports = std::collections::BTreeSet::new();
                for (output, assignment) in assignments {
                    if !valid_output(output) {
                        return Err("Expected one literal output name.");
                    }
                    assignment.launch(output).validate()?;
                    if let Some(port) = assignment.engine.beat_clock_port()
                        && !ports.insert(port)
                    {
                        return Err(
                            "Beat-clock ports must be unique across monitors. Choose another port or turn off one receiver.",
                        );
                    }
                }
                Ok(())
            }
        }
    }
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
    #[serde(rename = "paperx")]
    PaperX {
        #[serde(default)]
        settings: PaperXSettings,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<DropNumber>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pipe_count: Option<u8>,
        #[serde(default, skip_serializing_if = "PipesCamera::is_static")]
        camera: PipesCamera,
        #[serde(
            default = "DropNumber::one",
            skip_serializing_if = "DropNumber::is_one"
        )]
        camera_speed: DropNumber,
        #[serde(
            default = "DropNumber::one",
            skip_serializing_if = "DropNumber::is_one"
        )]
        radius: DropNumber,
        #[serde(default, skip_serializing_if = "PipesFinish::is_glossy")]
        finish: PipesFinish,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wireframe: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        glow: bool,
        #[serde(default, skip_serializing_if = "DropNumber::is_zero")]
        pulse: DropNumber,
        #[serde(default, skip_serializing_if = "AudioMode::is_off")]
        audio: AudioMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_app: Option<String>,
        #[serde(default, skip_serializing_if = "BeatClockSettings::is_default")]
        beat_clock: BeatClockSettings,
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

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSettings {
    pub mode: AudioMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_app: Option<String>,
    pub recipe: AudioRecipe,
    pub controls: AudioControls,
    #[serde(default, skip_serializing_if = "BeatClockSettings::is_default")]
    pub beat_clock: BeatClockSettings,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipesTheme {
    Classic,
    Jade,
    Everforest,
    Cyber,
    Copper,
    Mono,
    Nord,
    Sunset,
    Tokyo,
    Amber,
    Vapor,
    Aurora,
    Catppuccin,
    Gruvbox,
    Dracula,
    Rosepine,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipesCamera {
    #[default]
    Static,
    Orbit,
    Drift,
}
impl PipesCamera {
    pub fn is_static(&self) -> bool {
        *self == Self::Static
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipesFinish {
    #[default]
    Glossy,
    Matte,
    Metallic,
}
impl PipesFinish {
    pub fn is_glossy(&self) -> bool {
        *self == Self::Glossy
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipesJoints {
    Classic,
    Mixed,
    Teapot,
    Crystal,
    Gear,
}

#[cfg(test)]
#[test]
fn round_three_enums_preserve_wire_order_and_round_trip_toml() {
    use AudioVisualStyle::*;
    let styles = [
        Blend, Pulse, Drift, Strobe, Heat, Aurora, Liquid, Prism, Vortex,
    ];
    for (id, style) in styles.into_iter().enumerate() {
        let controls = AudioControls {
            visual_reactive: true,
            visual_style: style,
            ..Default::default()
        };
        let text = toml::to_string(&controls).unwrap();
        assert_eq!(toml::from_str::<AudioControls>(&text).unwrap(), controls);
        assert_eq!(style.wire_id(), id as u8);
        if style == Prism || style == Vortex {
            assert!(text.contains(if style == Prism {
                "\"prism\""
            } else {
                "\"vortex\""
            }));
        }
    }
    #[derive(Serialize, Deserialize)]
    struct Joints {
        joints: PipesJoints,
    }
    for (joints, name) in [
        (PipesJoints::Classic, "classic"),
        (PipesJoints::Mixed, "mixed"),
        (PipesJoints::Teapot, "teapot"),
        (PipesJoints::Crystal, "crystal"),
        (PipesJoints::Gear, "gear"),
    ] {
        let text = format!("joints = \"{name}\"\n");
        assert_eq!(toml::from_str::<Joints>(&text).unwrap().joints, joints);
        assert_eq!(toml::to_string(&Joints { joints }).unwrap(), text);
    }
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
                    audio_app: None,
                    recipe: p.recipe,
                    controls: p.audio_controls,
                    beat_clock: BeatClockSettings::default(),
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
        if let Engine::PaperToy { audio, .. } = &self.engine
            && (!audio.beat_clock.is_default() || audio.audio_app.is_some())
        {
            return None;
        }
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
            Engine::PaperX { settings } => {
                settings.validate()?;
                if !self.render.is_default() || !self.overrides.is_empty() {
                    return Err("XScreenSaver uses its own FPS and render scale controls.");
                }
                if let DisplayTarget::Named(name) = &self.selected_output
                    && !valid_output(name)
                {
                    return Err("Expected one literal output name.");
                }
            }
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
            Engine::Pipes {
                speed,
                pipe_count,
                camera_speed,
                radius,
                pulse,
                audio,
                audio_app,
                beat_clock,
                ..
            } => {
                validate_audio_app(*audio, audio_app.as_deref())?;
                beat_clock.validate()?;
                if *audio == AudioMode::SystemAndMicrophone {
                    return Err("3D Pipes supports one audio source at a time.");
                }
                if speed.is_some_and(|v| !(0.25..=4.0).contains(&f64::from(v))) {
                    return Err("Pipe speed must be from 0.25 to 4.");
                }
                if pipe_count.is_some_and(|v| !(1..=8).contains(&v)) {
                    return Err("Pipe count must be from 1 to 8.");
                }
                if !(0.25..=4.0).contains(&f64::from(*camera_speed)) {
                    return Err("Camera speed must be from 0.25 to 4.");
                }
                if !(0.5..=2.0).contains(&f64::from(*radius)) {
                    return Err("Pipe radius must be from 0.5 to 2.");
                }
                if !(0.0..=2.0).contains(&f64::from(*pulse)) {
                    return Err("Pipe pulse must be from 0 to 2.");
                }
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
                validate_audio_app(audio.mode, audio.audio_app.as_deref())?;
                audio.controls.validate_with_beat_clock(
                    audio.mode,
                    audio.recipe,
                    audio.beat_clock,
                )?;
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DocumentV3<T> {
    version: i64,
    revision: i64,
    last_confirmed: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playlist: Option<Playlist>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
enum ProfileV3 {
    Shared {
        #[serde(default)]
        render: RenderPreferences,
        #[serde(default, skip_serializing_if = "OutputOverrides::is_empty")]
        overrides: OutputOverrides,
        engine: Engine,
    },
    Independent {
        assignments: BTreeMap<String, Assignment>,
        #[serde(default, skip_serializing_if = "OutputOverrides::is_empty")]
        overrides: OutputOverrides,
    },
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
    let (revision, profile, playlist) = match version {
        1 => {
            let doc: DocumentV1 = toml::from_str(text).map_err(|e| corrupt(&e.to_string()))?;
            let profile = ConfirmedProfile::from(doc.last_confirmed);
            if profile.legacy_glsl().is_none() {
                return Err(corrupt("unsupported v1 audio settings"));
            }
            (doc.revision, profile.into(), None)
        }
        2 => {
            let doc: DocumentV2<ConfirmedProfile> =
                toml::from_str(text).map_err(|e| corrupt(&e.to_string()))?;
            (doc.revision, doc.last_confirmed.into(), None)
        }
        3 => {
            let doc: DocumentV3<ProfileV3> =
                toml::from_str(text).map_err(|e| corrupt(&e.to_string()))?;
            let profile = match doc.last_confirmed {
                ProfileV3::Shared {
                    render,
                    overrides,
                    engine,
                } => WallpaperProfile::Shared(ConfirmedProfile {
                    selected_output: DisplayTarget::All,
                    render,
                    overrides,
                    engine,
                }),
                ProfileV3::Independent {
                    assignments,
                    overrides,
                } => WallpaperProfile::Independent {
                    assignments,
                    overrides,
                },
            };
            (doc.revision, profile, doc.playlist)
        }
        _ => return Err(StoreError::UnsupportedVersion(version)),
    };
    if revision <= 0 {
        return Err(corrupt("revision must be positive"));
    }
    profile.validate().map_err(corrupt)?;
    Ok(Some(SavedProfile {
        revision,
        profile,
        playlist,
        v3: version == 3,
    }))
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

pub fn save_wallpaper(
    dir: &Path,
    expected: Option<&SavedProfile>,
    profile: &WallpaperProfile,
) -> Result<i64, StoreError> {
    save_record(dir, expected, profile, || Ok(()), File::sync_all)
}

/// Validate and measure the exact document before playback is changed.
pub fn preflight(
    expected: Option<&SavedProfile>,
    profile: &WallpaperProfile,
) -> Result<(), StoreError> {
    let revision = next_revision(expected)?;
    encode(revision, profile, expected).map(drop)
}

fn next_revision(expected: Option<&SavedProfile>) -> Result<i64, StoreError> {
    expected
        .map_or(0, |s| s.revision)
        .checked_add(1)
        .ok_or(StoreError::RevisionExhausted)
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
    static BEFORE_DIRECTORY_SYNC: LazyLock<Mutex<HashMap<PathBuf, Hook>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    #[must_use]
    pub struct Registration(PathBuf, &'static Mutex<HashMap<PathBuf, Hook>>);

    impl Drop for Registration {
        fn drop(&mut self) {
            self.1.lock().unwrap().remove(&self.0);
        }
    }

    pub fn before_next_replace(
        dir: &Path,
        hook: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> Registration {
        register(&BEFORE_REPLACE, dir, Box::new(hook))
    }

    pub fn before_next_directory_sync(
        dir: &Path,
        hook: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> Registration {
        register(&BEFORE_DIRECTORY_SYNC, dir, Box::new(hook))
    }

    fn register(
        hooks: &'static Mutex<HashMap<PathBuf, Hook>>,
        dir: &Path,
        hook: Hook,
    ) -> Registration {
        let dir = std::path::absolute(dir).unwrap();
        let replaced = hooks.lock().unwrap().insert(dir.clone(), hook);
        assert!(replaced.is_none());
        Registration(dir, hooks)
    }

    pub(super) fn run_before_replace(dir: &Path) -> io::Result<()> {
        let hook = BEFORE_REPLACE.lock().unwrap().remove(dir);
        hook.map_or(Ok(()), |run| run())
    }

    pub(super) fn run_before_directory_sync(dir: &Path) -> io::Result<()> {
        let hook = BEFORE_DIRECTORY_SYNC.lock().unwrap().remove(dir);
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
    save_record(
        dir,
        expected,
        &profile.clone().into(),
        before_replace,
        sync_directory,
    )
}

fn save_record(
    dir: &Path,
    expected: Option<&SavedProfile>,
    profile: &WallpaperProfile,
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
    let revision = next_revision(expected)?;
    let text = encode(revision, profile, expected)?;
    let mut staging = NamedTempFile::with_prefix_in(".launcher-", &dir)?;
    staging.write_all(text.as_bytes())?;
    staging.as_file().sync_all()?;
    #[cfg(feature = "test-hooks")]
    test_hooks::run_before_replace(&dir)?;
    before_replace()?;
    staging.persist(path).map_err(|e| e.error)?;
    #[cfg(feature = "test-hooks")]
    test_hooks::run_before_directory_sync(&dir).map_err(StoreError::DurabilityUncertain)?;
    sync_directory(&lock.0).map_err(StoreError::DurabilityUncertain)?;
    Ok(revision)
}

fn encode(
    revision: i64,
    profile: &WallpaperProfile,
    expected: Option<&SavedProfile>,
) -> Result<String, StoreError> {
    if expected.is_some_and(SavedProfile::is_v3)
        && matches!(profile, WallpaperProfile::LegacyNamed(_))
    {
        return Err(StoreError::InvalidCandidate("Choose an independent assignment or the shared policy; a v3 profile cannot be downgraded to a legacy target.".into()));
    }
    profile
        .validate()
        .map_err(|e| StoreError::InvalidCandidate(e.into()))?;
    let text = match profile {
        WallpaperProfile::Shared(p) if expected.is_some_and(SavedProfile::is_v3) => {
            #[derive(Serialize)]
            struct Shared<'a> {
                mode: &'static str,
                render: RenderPreferences,
                engine: &'a Engine,
                #[serde(skip_serializing_if = "OutputOverrides::is_empty")]
                overrides: &'a OutputOverrides,
            }
            toml::to_string(&DocumentV3 {
                version: 3,
                revision,
                playlist: expected.and_then(|p| p.playlist),
                last_confirmed: Shared {
                    mode: "shared",
                    render: p.render,
                    engine: &p.engine,
                    overrides: &p.overrides,
                },
            })
        }
        WallpaperProfile::Shared(p) | WallpaperProfile::LegacyNamed(p) => match p.to_v1() {
            Some(last_confirmed) => toml::to_string(&DocumentV1 {
                version: 1,
                revision,
                last_confirmed,
            }),
            None => toml::to_string(&DocumentV2 {
                version: 2,
                revision,
                last_confirmed: p,
            }),
        },
        WallpaperProfile::Independent {
            assignments,
            overrides,
        } => {
            #[derive(Serialize)]
            struct Independent<'a> {
                mode: &'static str,
                assignments: &'a BTreeMap<String, Assignment>,
                #[serde(skip_serializing_if = "OutputOverrides::is_empty")]
                overrides: &'a OutputOverrides,
            }
            toml::to_string(&DocumentV3 {
                version: 3,
                revision,
                playlist: expected.and_then(|p| p.playlist),
                last_confirmed: Independent {
                    mode: "independent",
                    assignments,
                    overrides,
                },
            })
        }
    }
    .map_err(|e| StoreError::InvalidCandidate(e.to_string()))?;
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(StoreError::InvalidCandidate(
            "document exceeds 8 MiB".into(),
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests;
