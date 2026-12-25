// SPDX-License-Identifier: GPL-3.0-only
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const MAX_PAPERX_TRANSITION_MS: u16 = 2_000;

pub fn valid_paperx_hack(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

/// A finite f32 in 0.25..=1.0, so the profile remains structurally Eq.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaperXScale(f32);
impl Eq for PaperXScale {}
impl From<f32> for PaperXScale {
    fn from(value: f32) -> Self {
        Self(if value.is_nan() {
            0.75
        } else {
            value.clamp(0.25, 1.)
        })
    }
}
impl From<PaperXScale> for f32 {
    fn from(value: PaperXScale) -> Self {
        value.0
    }
}
impl Default for PaperXScale {
    fn default() -> Self {
        Self(0.75)
    }
}
impl Serialize for PaperXScale {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f32(self.0)
    }
}
impl<'de> Deserialize<'de> for PaperXScale {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        f32::deserialize(d).map(Self::from)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PaperXRotation {
    #[default]
    Fixed,
    IntervalSeconds(u32),
    BeatBars {
        bars: u32,
        port: u16,
    },
}

impl PaperXRotation {
    pub fn is_fixed(&self) -> bool {
        *self == Self::Fixed
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum PaperXCategory {
    #[default]
    #[serde(rename = "all")]
    All,
    #[serde(rename = "2d")]
    Only2d,
    #[serde(rename = "gl")]
    OnlyGl,
}

impl PaperXCategory {
    pub fn is_all(&self) -> bool {
        *self == Self::All
    }

    pub fn flag(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Only2d => "2d",
            Self::OnlyGl => "gl",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PaperXSettings {
    pub hack: String,
    #[serde(deserialize_with = "fps")]
    pub fps: u32,
    pub render_scale: PaperXScale,
    #[serde(skip_serializing_if = "is_zero")]
    pub transition_ms: u16,
    #[serde(skip_serializing_if = "PaperXCategory::is_all")]
    pub category: PaperXCategory,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub excluded_hacks: Vec<String>,
    #[serde(skip_serializing_if = "PaperXRotation::is_fixed")]
    pub rotation: PaperXRotation,
}
fn is_zero(value: &u16) -> bool {
    *value == 0
}
fn fps<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    i64::deserialize(d).map(|n| n.clamp(1, 60) as u32)
}
impl Default for PaperXSettings {
    fn default() -> Self {
        Self {
            hack: "glmatrix".into(),
            fps: 30,
            render_scale: Default::default(),
            transition_ms: 0,
            rotation: Default::default(),
            category: Default::default(),
            excluded_hacks: Vec::new(),
        }
    }
}
impl PaperXSettings {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_paperx_hack(&self.hack) {
            return Err("Invalid XScreenSaver hack ID.");
        }
        if !(1..=60).contains(&self.fps) {
            return Err("XScreenSaver FPS must be between 1 and 60.");
        }
        if self.transition_ms > MAX_PAPERX_TRANSITION_MS {
            return Err("Enter a transition duration from 0 to 2000 milliseconds.");
        }
        match self.rotation {
            PaperXRotation::IntervalSeconds(n) if !(5..=86_400).contains(&n) => {
                return Err("Enter a rotation interval from 5 to 86400 seconds.");
            }
            PaperXRotation::BeatBars { bars, .. } if !(1..=64).contains(&bars) => {
                return Err("Enter a rotation interval from 1 to 64 bars.");
            }
            PaperXRotation::BeatBars { port, .. } if port < super::MIN_BEAT_CLOCK_PORT => {
                return Err("Enter a beat clock port from 1024 to 65535.");
            }
            _ => (),
        }
        let mut ids = std::collections::BTreeSet::new();
        for id in &self.excluded_hacks {
            if !valid_paperx_hack(id) {
                return Err(
                    "Enter excluded hack IDs separated by commas (for example, bsod, xmatrix).",
                );
            }
            if !ids.insert(id) {
                return Err("List each excluded hack only once.");
            }
        }
        Ok(())
    }
}
