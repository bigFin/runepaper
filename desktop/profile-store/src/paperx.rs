// SPDX-License-Identifier: GPL-3.0-only
use serde::{Deserialize, Deserializer, Serialize, Serializer};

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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PaperXSettings {
    pub hack: String,
    #[serde(deserialize_with = "fps")]
    pub fps: u32,
    pub render_scale: PaperXScale,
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
        Ok(())
    }
}
