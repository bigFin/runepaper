//! Saved paperdrop intent. Filesystem availability is checked at launch, not
//! while reading the saved record: a removed drive must not corrupt a profile.
use crate::{AudioMode, BeatClockSettings, MAX_IDENTIFIER_BYTES};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum DropPreset {
    Bundled {},
    BundledPreset {
        name: String,
    },
    Mashup {
        // TOML integers are signed; use decimal text, like the Pipes seed,
        // so every seed accepted by paperdrop can round-trip.
        #[serde(with = "mashup_seed")]
        seed: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
    },
    MashupSlots {
        motion: String,
        overlays: String,
        warp: String,
        comp: String,
    },
    File {
        path: String,
    },
    Directory {
        path: String,
    },
    Milk2 {
        path: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        override_blend: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        override_weight: bool,
    },
}

mod mashup_seed {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(seed: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(seed)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let text = String::deserialize(d)?;
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(D::Error::custom("expected unsigned decimal mashup seed"));
        }
        text.parse().map_err(D::Error::custom)
    }
}

impl Default for DropPreset {
    fn default() -> Self {
        Self::Bundled {}
    }
}

impl DropPreset {
    pub fn mashup_slots(&self) -> Option<[&str; 4]> {
        match self {
            Self::MashupSlots {
                motion,
                overlays,
                warp,
                comp,
            } => Some([motion, overlays, warp, comp]),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DropBlend {
    #[default]
    Mix,
    Add,
    Screen,
    Multiply,
    Difference,
    LumaKey,
    Wipe,
    RadialSplit,
    BeatCrossfade,
    SpiralWipe,
    LumaMask,
    KaleidoMerge,
    WaveWipe,
    RingBurst,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DropMirror {
    #[default]
    Off,
    Horizontal,
    Vertical,
    Quad,
}

impl DropMirror {
    pub fn is_off(&self) -> bool {
        *self == Self::Off
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
            Self::Quad => "quad",
        }
    }
}

/// A finite TOML number; finite values compare reflexively, including zero.
#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct DropNumber(f64);
impl Eq for DropNumber {}
impl DropNumber {
    pub fn is_zero(&self) -> bool {
        self.0 == 0.0
    }

    pub const fn one() -> Self {
        Self(1.0)
    }

    pub fn is_one(&self) -> bool {
        *self == Self::one()
    }
}
impl TryFrom<f64> for DropNumber {
    type Error = &'static str;
    fn try_from(value: f64) -> Result<Self, Self::Error> {
        if !value.is_finite() {
            return Err("Enter a finite number.");
        }
        Ok(Self(if value == 0. { 0. } else { value }))
    }
}
impl From<DropNumber> for f64 {
    fn from(number: DropNumber) -> Self {
        number.0
    }
}
impl std::fmt::Display for DropNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Legacy leaves playlist pacing to projectM's preset duration.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DropCycle {
    #[default]
    Legacy,
    Seconds(u32),
    Bars(u32),
}

impl DropCycle {
    pub fn is_legacy(&self) -> bool {
        *self == Self::Legacy
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DropHardcut {
    #[default]
    Off,
    Soft,
    Medium,
    Punchy,
}

impl DropHardcut {
    pub const CHOICES: [Self; 4] = [Self::Off, Self::Soft, Self::Medium, Self::Punchy];
    pub fn is_off(&self) -> bool {
        *self == Self::Off
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Soft => "soft",
            Self::Medium => "medium",
            Self::Punchy => "punchy",
        }
    }
}

fn speed_is_default(speed: &f32) -> bool {
    *speed == 1.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DropSettings {
    pub preset: DropPreset,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deck_b: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deck_b_bundled: Option<String>,
    pub blend_mode: DropBlend,
    pub blend_weight: DropNumber,
    pub kaleidoscope: u8,
    pub hue_shift: DropNumber,
    pub saturation: DropNumber,
    pub brightness: DropNumber,
    pub preset_duration: DropNumber,
    #[serde(skip_serializing_if = "DropCycle::is_legacy")]
    pub cycle: DropCycle,
    pub beat_sensitivity: DropNumber,
    pub audio: AudioMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_app: Option<String>,
    #[serde(skip_serializing_if = "DropHardcut::is_off")]
    pub hardcut: DropHardcut,
    #[serde(skip_serializing_if = "speed_is_default")]
    pub speed: f32,
    #[serde(default, skip_serializing_if = "DropNumber::is_zero")]
    pub bloom: DropNumber,
    #[serde(default, skip_serializing_if = "DropMirror::is_off")]
    pub mirror: DropMirror,
    #[serde(default, skip_serializing_if = "DropNumber::is_zero")]
    pub vignette: DropNumber,
    #[serde(default, skip_serializing_if = "DropNumber::is_zero")]
    pub chromatic: DropNumber,
    #[serde(default, skip_serializing_if = "BeatClockSettings::is_default")]
    pub beat_clock: BeatClockSettings,
}
// Keep Eq total even for drafts or deserialized values not yet validated.
impl PartialEq for DropSettings {
    fn eq(&self, other: &Self) -> bool {
        self.preset == other.preset
            && self.deck_b == other.deck_b
            && self.deck_b_bundled == other.deck_b_bundled
            && self.blend_mode == other.blend_mode
            && self.blend_weight == other.blend_weight
            && self.kaleidoscope == other.kaleidoscope
            && self.hue_shift == other.hue_shift
            && self.saturation == other.saturation
            && self.brightness == other.brightness
            && self.preset_duration == other.preset_duration
            && self.cycle == other.cycle
            && self.beat_sensitivity == other.beat_sensitivity
            && self.audio == other.audio
            && self.audio_app == other.audio_app
            && self.hardcut == other.hardcut
            && self.speed.to_bits() == other.speed.to_bits()
            && self.bloom == other.bloom
            && self.mirror == other.mirror
            && self.vignette == other.vignette
            && self.chromatic == other.chromatic
            && self.beat_clock == other.beat_clock
    }
}
impl Eq for DropSettings {}

impl Default for DropSettings {
    fn default() -> Self {
        Self {
            preset: DropPreset::default(),
            deck_b: None,
            deck_b_bundled: None,
            blend_mode: DropBlend::Mix,
            blend_weight: DropNumber(0.5),
            kaleidoscope: 1,
            hue_shift: DropNumber(0.),
            saturation: DropNumber(1.),
            brightness: DropNumber(1.),
            preset_duration: DropNumber(30.),
            cycle: DropCycle::Legacy,
            beat_sensitivity: DropNumber(1.),
            audio: AudioMode::Off,
            audio_app: None,
            hardcut: DropHardcut::Off,
            speed: 1.0,
            bloom: Default::default(),
            mirror: DropMirror::Off,
            vignette: Default::default(),
            chromatic: Default::default(),
            beat_clock: BeatClockSettings::default(),
        }
    }
}
impl DropSettings {
    pub fn is_playlist(&self) -> bool {
        matches!(
            self.preset,
            DropPreset::Bundled {} | DropPreset::Directory { .. }
        )
    }

    pub fn can_export_milk2(&self) -> bool {
        matches!(self.preset, DropPreset::Milk2 { .. })
            || self.deck_b.is_some()
            || self.deck_b_bundled.is_some()
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        match &self.preset {
            DropPreset::Bundled {} | DropPreset::Mashup { dir: None, .. } => (),
            DropPreset::BundledPreset { name } => validate_bundled_preset(name)?,
            preset @ DropPreset::MashupSlots { .. } => {
                for name in preset.mashup_slots().unwrap() {
                    validate_bundled_preset(name)?;
                    if name.contains(',') {
                        return Err("Mashup DNA preset names cannot contain commas.");
                    }
                }
            }
            DropPreset::Mashup {
                dir: Some(path), ..
            } => validate_path(path, None)?,
            DropPreset::File { path } => validate_path(path, Some("milk"))?,
            DropPreset::Milk2 { path, .. } => {
                validate_path(path, Some("milk2"))?;
                if self.deck_b.is_some() || self.deck_b_bundled.is_some() || !self.cycle.is_legacy()
                {
                    return Err("A .milk2 file supplies both decks and cannot be cycled.");
                }
            }
            DropPreset::Directory { path } => validate_path(path, None)?,
        }
        if self.deck_b.is_some() && self.deck_b_bundled.is_some() {
            return Err("Choose either a starter or a file for Deck B, not both.");
        }
        if let Some(path) = &self.deck_b {
            validate_path(path, Some("milk"))?;
        }
        if let Some(name) = &self.deck_b_bundled {
            validate_bundled_preset(name)?;
        }
        for (value, min, max, error) in [
            (
                self.blend_weight,
                0.,
                1.,
                "Blend weight must be from 0 to 1.",
            ),
            (
                self.hue_shift,
                0.,
                360.,
                "Hue must be from 0 to 360 degrees.",
            ),
            (self.saturation, 0., 2., "Saturation must be from 0 to 2."),
            (self.brightness, 0., 2., "Brightness must be from 0 to 2."),
            (self.bloom, 0., 1., "Bloom must be from 0 to 1."),
            (self.vignette, 0., 1., "Vignette must be from 0 to 1."),
            (self.chromatic, 0., 1., "Chromatic must be from 0 to 1."),
            (
                self.preset_duration,
                0.001,
                1e9,
                "Preset duration must be from 0.001 to 1000000000 seconds.",
            ),
            (
                self.beat_sensitivity,
                0.,
                f32::MAX as f64,
                "Beat sensitivity must be from 0 to the maximum finite 32-bit float.",
            ),
        ] {
            if !(min..=max).contains(&value.0) {
                return Err(error);
            }
        }
        if !matches!(self.kaleidoscope, 1 | 2 | 4 | 6) {
            return Err("Kaleidoscope must be Off, 2×, 4×, or 6×.");
        }
        if self.audio == AudioMode::SystemAndMicrophone {
            return Err("MilkDrop supports one audio source at a time.");
        }
        crate::validate_audio_app(self.audio, self.audio_app.as_deref())?;
        self.beat_clock.validate()?;
        if !(0.25..=3.0).contains(&self.speed) {
            return Err("Speed must be from 0.25 to 3.");
        }
        if !self.hardcut.is_off()
            && (!self.is_playlist()
                || (self.audio == AudioMode::Off && self.beat_clock.active_port().is_none()))
        {
            return Err("Hardcut requires a preset playlist and audio capture or a beat clock.");
        }
        if !self.cycle.is_legacy()
            && !matches!(
                self.preset,
                DropPreset::Bundled {} | DropPreset::Directory { .. }
            )
        {
            return Err("Cycling Deck A requires All Starters or a preset folder.");
        }
        match self.cycle {
            DropCycle::Seconds(n) if !(5..=86_400).contains(&n) => {
                return Err("Enter a cycle interval from 5 to 86400 seconds.");
            }
            DropCycle::Bars(n) if !(1..=64).contains(&n) => {
                return Err("Enter a cycle interval from 1 to 64 bars.");
            }
            DropCycle::Bars(_) if self.beat_clock.active_port().is_none() => {
                return Err("Cycling by bars requires the beat clock.");
            }
            _ => (),
        }
        Ok(())
    }
}

/// Match paperdrop's literal basename rules, with the profile identifier limit.
pub fn validate_bundled_preset(name: &str) -> Result<(), &'static str> {
    if name.len() > MAX_IDENTIFIER_BYTES
        || !name.ends_with(".milk")
        || name.contains(['/', '\\'])
        || name.contains("..")
        || name.chars().any(char::is_control)
    {
        return Err("Choose a bundled .milk preset by basename (up to 4096 bytes).");
    }
    Ok(())
}

fn validate_path(text: &str, extension: Option<&str>) -> Result<(), &'static str> {
    let path = Path::new(text);
    if !path.is_absolute()
        || text.len() > MAX_IDENTIFIER_BYTES
        || text.chars().any(char::is_control)
    {
        return Err("Enter an absolute preset path without control characters (up to 4096 bytes).");
    }
    if let Some(ext) = extension
        && !text
            .get(text.len().saturating_sub(ext.len() + 1)..)
            .and_then(|suffix| suffix.strip_prefix('.'))
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ext))
    {
        return Err(if ext == "milk2" {
            "Choose a .milk2 double preset file."
        } else {
            "Choose a .milk preset file."
        });
    }
    Ok(())
}
