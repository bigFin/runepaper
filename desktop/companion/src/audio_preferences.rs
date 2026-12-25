// SPDX-License-Identifier: GPL-3.0-only
//! Wallpaper intent only. The controller never reads this file on Restore or Retry.
use crate::{
    preference_store::{PreferenceStore, Preferences},
    render_preferences::source_key,
};
use papertoy_profile_store::{
    AudioControls, AudioMode, AudioRecipe, AudioVisualStyle, BeatClockSettings, validate_audio_app,
};
pub const MODES: [(&str, AudioMode); 4] = [
    ("Off", AudioMode::Off),
    ("System playback", AudioMode::SystemPlayback),
    ("Microphone", AudioMode::Microphone),
    ("System + Microphone", AudioMode::SystemAndMicrophone),
];
pub const RECIPES: [(&str, AudioRecipe); 17] = [
    ("Shader only", AudioRecipe::ShaderOnly),
    ("Soft Glow", AudioRecipe::SoftGlow),
    ("Pulse Zoom", AudioRecipe::PulseZoom),
    ("Heat Shift", AudioRecipe::HeatShift),
    ("Impact Flash", AudioRecipe::ImpactFlash),
    ("Shock Ring", AudioRecipe::ShockRing),
    ("Prism Bloom", AudioRecipe::PrismBloom),
    ("Bass Ripple", AudioRecipe::BassRipple),
    ("Kaleido Pulse", AudioRecipe::KaleidoPulse),
    ("Film Grain", AudioRecipe::FilmGrain),
    ("Radial Blur", AudioRecipe::RadialBlur),
    ("Vignette Pulse", AudioRecipe::VignettePulse),
    ("Scanline Sync", AudioRecipe::ScanlineSync),
    ("Chroma Split", AudioRecipe::ChromaSplit),
    ("Zoom Twist", AudioRecipe::ZoomTwist),
    ("Velvet Pulse", AudioRecipe::VelvetPulse),
    ("Horizon Sway", AudioRecipe::HorizonSway),
];
pub const VISUAL_STYLES: [(&str, AudioVisualStyle); 9] = [
    ("Blend", AudioVisualStyle::Blend),
    ("Pulse", AudioVisualStyle::Pulse),
    ("Drift", AudioVisualStyle::Drift),
    ("Strobe", AudioVisualStyle::Strobe),
    ("Heat", AudioVisualStyle::Heat),
    ("Aurora", AudioVisualStyle::Aurora),
    ("Liquid", AudioVisualStyle::Liquid),
    ("Prism", AudioVisualStyle::Prism),
    ("Vortex", AudioVisualStyle::Vortex),
];
pub fn label(mode: AudioMode) -> &'static str {
    MODES.into_iter().find(|(_, m)| *m == mode).unwrap().0
}
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Global {
    pub audio: AudioMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_app: Option<String>,
    pub recipe: AudioRecipe,
    pub controls: AudioControls,
    #[serde(default, skip_serializing_if = "BeatClockSettings::is_default")]
    pub beat_clock: BeatClockSettings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Override {
    pub audio: Option<AudioMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_app: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_apps: bool,
    pub recipe: Option<AudioRecipe>,
    pub time_reactive: Option<bool>,
    pub time_strength_percent: Option<u16>,
    pub visual_reactive: Option<bool>,
    pub visual_strength_percent: Option<u16>,
    pub recipe_strength_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_style: Option<AudioVisualStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_audio_channel0: Option<bool>,
}

impl Override {
    fn validate_app(&self) -> Result<(), &'static str> {
        if self.all_apps && self.audio_app.is_some() {
            return Err("Choose all apps or a specific playback app, not both.");
        }
        validate_audio_app(
            self.audio.unwrap_or(AudioMode::SystemPlayback),
            self.audio_app.as_deref(),
        )
    }

    fn merge(&self, base: AudioControls) -> AudioControls {
        AudioControls {
            time_reactive: self.time_reactive.unwrap_or(base.time_reactive),
            time_strength_percent: self
                .time_strength_percent
                .unwrap_or(base.time_strength_percent),
            visual_reactive: self.visual_reactive.unwrap_or(base.visual_reactive),
            visual_strength_percent: self
                .visual_strength_percent
                .unwrap_or(base.visual_strength_percent),
            recipe_strength_percent: self
                .recipe_strength_percent
                .unwrap_or(base.recipe_strength_percent),
            visual_style: self.visual_style.unwrap_or(base.visual_style),
            bind_audio_channel0: self.bind_audio_channel0.unwrap_or(base.bind_audio_channel0),
        }
    }
}

pub fn resolve(global: &Global, item: &Override) -> (AudioMode, AudioRecipe, AudioControls) {
    let audio = item.audio.unwrap_or(global.audio);
    let defaults = AudioControls::default();
    if audio == AudioMode::Off && !global.beat_clock.enabled {
        return (audio, AudioRecipe::ShaderOnly, defaults);
    }
    let recipe = item.recipe.unwrap_or(global.recipe);
    let mut controls = item.merge(global.controls);
    if audio == AudioMode::Off {
        controls.bind_audio_channel0 = false;
    }
    if recipe != global.recipe
        && item.recipe_strength_percent.is_none()
        && let Some(strength) = recipe.new_recipe_strength()
    {
        controls.recipe_strength_percent = strength;
    }
    if recipe == AudioRecipe::ShaderOnly {
        controls.recipe_strength_percent = defaults.recipe_strength_percent;
    }
    if !controls.time_reactive {
        controls.time_strength_percent = defaults.time_strength_percent;
    }
    if !controls.visual_reactive {
        controls.visual_strength_percent = defaults.visual_strength_percent;
        controls.visual_style = defaults.visual_style;
    }
    (audio, recipe, controls)
}

pub fn resolve_app(global: &Global, item: &Override) -> Option<String> {
    if item.audio.unwrap_or(global.audio) != AudioMode::SystemPlayback || item.all_apps {
        None
    } else {
        item.audio_app.clone().or_else(|| global.audio_app.clone())
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    version: u32,
    global: Option<Global>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    shaders: BTreeMap<String, Override>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: 1,
            global: None,
            shaders: BTreeMap::new(),
        }
    }
}

impl Preferences for Document {
    const FILENAME: &'static str = "audio_preferences.toml";
    fn validate(&self) -> io::Result<()> {
        if self.version != 1 {
            return Err(io::Error::other("Unsupported audio preferences version."));
        }
        if let Some(global) = &self.global {
            validate_audio_app(global.audio, global.audio_app.as_deref())
                .map_err(io::Error::other)?;
            global
                .controls
                .validate_strengths()
                .map_err(io::Error::other)?;
            global.beat_clock.validate().map_err(io::Error::other)?;
        }
        for (key, item) in &self.shaders {
            if source_key(Path::new(key)).is_none() || *item == Override::default() {
                return Err(io::Error::other(
                    "Invalid shader path or empty audio override.",
                ));
            }
            item.validate_app().map_err(io::Error::other)?;
            item.merge(Default::default())
                .validate_strengths()
                .map_err(io::Error::other)?;
        }
        Ok(())
    }
}

pub type Store = PreferenceStore<Document>;

impl Store {
    pub fn global(&self) -> Option<Global> {
        self.prefs.global.clone()
    }

    pub fn item(&self, path: &Path) -> Override {
        source_key(path)
            .and_then(|key| self.prefs.shaders.get(key))
            .cloned()
            .unwrap_or_default()
    }

    pub fn save_item(&mut self, path: &Path, item: Override) -> Result<(), String> {
        self.update_item(path, item, None)
    }

    pub fn save_global(&mut self, global: Global) -> Result<(), String> {
        validate_audio_app(global.audio, global.audio_app.as_deref())?;
        global.controls.validate_strengths()?;
        global.beat_clock.validate()?;
        self.save(|doc| doc.global = Some(global))
    }

    // Publish both layers together so a failed write cannot save just one.
    pub fn save_with_item(
        &mut self,
        global: Global,
        path: &Path,
        item: Override,
    ) -> Result<(), String> {
        validate_audio_app(global.audio, global.audio_app.as_deref())?;
        global.controls.validate_strengths()?;
        global.beat_clock.validate()?;
        self.update_item(path, item, Some(global))
    }

    fn update_item(
        &mut self,
        path: &Path,
        item: Override,
        global: Option<Global>,
    ) -> Result<(), String> {
        let key = source_key(path).ok_or("Invalid audio override path.")?;
        item.validate_app()?;
        item.merge(Default::default()).validate_strengths()?;
        self.save(|doc| {
            if let Some(global) = global {
                doc.global = Some(global);
            }
            if item == Override::default() {
                doc.shaders.remove(key);
            } else {
                doc.shaders.insert(key.into(), item);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn playback_app_override_inherits_selects_or_clears_without_arming_microphone() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let path = Path::new("/shader.glsl");
        let global = Global {
            audio: AudioMode::SystemPlayback,
            audio_app: Some("Global App".into()),
            ..Default::default()
        };
        let mut prefs = Store::load(&profile);
        prefs.save_global(global.clone()).unwrap();
        assert_eq!(
            resolve_app(&global, &prefs.item(path)).as_deref(),
            Some("Global App")
        );
        prefs
            .save_item(
                path,
                Override {
                    audio_app: Some("Shader App".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut prefs = Store::load(&profile);
        assert_eq!(
            resolve_app(&prefs.global().unwrap(), &prefs.item(path)).as_deref(),
            Some("Shader App")
        );
        prefs
            .save_item(
                path,
                Override {
                    all_apps: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(resolve_app(&global, &prefs.item(path)), None);
        let mic = Override {
            audio: Some(AudioMode::Microphone),
            ..Default::default()
        };
        assert_eq!(resolve_app(&global, &mic), None);
        assert!(
            prefs
                .save_item(
                    path,
                    Override {
                        audio_app: Some("Misconfigured".into()),
                        ..mic
                    }
                )
                .is_err()
        );
    }

    #[test]
    fn sparse_overrides_follow_defaults_and_normalize_only_after_merging() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("profile");
        let file = dir.join(Document::FILENAME);
        let a = Path::new("/one/Same.glsl");
        let b = Path::new("/two/Same.glsl");
        let mut store = Store::load(&dir);
        assert_eq!(
            resolve(&store.global().unwrap_or_default(), &store.item(a)),
            (
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                AudioControls::default()
            )
        );
        let mut global = Global {
            audio: AudioMode::SystemPlayback,
            audio_app: None,
            recipe: AudioRecipe::SoftGlow,
            controls: AudioControls {
                time_reactive: true,
                time_strength_percent: 222,
                visual_reactive: false,
                visual_strength_percent: 350,
                recipe_strength_percent: 43,
                ..Default::default()
            },
            beat_clock: Default::default(),
        };
        store.save_global(global.clone()).unwrap();
        let mut stale = Store::load(&dir);
        let item = Override {
            recipe: Some(AudioRecipe::ShaderOnly),
            time_reactive: Some(false),
            visual_reactive: Some(true),
            ..Default::default()
        };
        store.save_item(a, item.clone()).unwrap();
        assert!(stale.save_item(b, item.clone()).is_err());
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut store = Store::load(&dir);
        assert_eq!(store.item(a), item);
        assert_eq!(
            resolve(&global, &store.item(a)),
            (
                AudioMode::SystemPlayback,
                AudioRecipe::ShaderOnly,
                AudioControls {
                    visual_reactive: true,
                    visual_strength_percent: 350,
                    ..Default::default()
                }
            )
        );
        assert_eq!(
            resolve(&global, &store.item(b)).2.time_strength_percent,
            222
        );
        assert_eq!(
            resolve(
                &global,
                &Override {
                    audio: Some(AudioMode::Off),
                    ..item
                }
            ),
            (
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                AudioControls::default()
            )
        );
        store.save_item(a, Override::default()).unwrap();
        assert!(!fs::read_to_string(&file).unwrap().contains("shaders"));
        global.controls.time_strength_percent = 999;
        store.save_global(global).unwrap();
        let store = Store::load(&dir);
        for path in [a, b] {
            let (_, recipe, controls) = resolve(&store.global().unwrap(), &store.item(path));
            assert_eq!(recipe, AudioRecipe::SoftGlow);
            assert_eq!(controls.time_strength_percent, 999);
            assert_eq!(controls.recipe_strength_percent, 43);
        }
    }

    #[test]
    fn all_modes_round_trip_as_intent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config");
        let path = Path::new("/shader.glsl");
        for ((_, audio), name) in MODES.into_iter().zip([
            "off",
            "system-playback",
            "microphone",
            "system-and-microphone",
        ]) {
            Store::load(&dir)
                .save_with_item(
                    Global {
                        audio,
                        ..Default::default()
                    },
                    path,
                    Override {
                        audio: Some(audio),
                        ..Default::default()
                    },
                )
                .unwrap();
            let store = Store::load(&dir);
            assert_eq!(store.global().unwrap().audio, audio);
            assert_eq!(store.item(path).audio, Some(audio));
            assert_eq!(
                fs::read_to_string(dir.join(Document::FILENAME))
                    .unwrap()
                    .matches(&format!("\"{name}\""))
                    .count(),
                2
            );
        }
    }
    #[test]
    fn visual_style_and_channel_binding_persist_and_merge_independently() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("profile");
        let path = Path::new("/music.glsl");
        let global = Global {
            audio: AudioMode::SystemPlayback,
            audio_app: None,
            recipe: AudioRecipe::ShockRing,
            controls: AudioControls {
                visual_style: AudioVisualStyle::Heat,
                bind_audio_channel0: true,
                recipe_strength_percent: 23,
                ..Default::default()
            },
            beat_clock: Default::default(),
        };
        let item = Override {
            visual_reactive: Some(true),
            visual_style: Some(AudioVisualStyle::Drift),
            bind_audio_channel0: Some(false),
            ..Default::default()
        };
        Store::load(&dir)
            .save_with_item(global, path, item.clone())
            .unwrap();
        let store = Store::load(&dir);
        let global = store.global().unwrap();
        assert_eq!(global.controls.visual_style, AudioVisualStyle::Heat);
        assert_eq!(store.item(path), item);
        let (mode, recipe, controls) = resolve(&global, &store.item(path));
        assert_eq!(controls.visual_style, AudioVisualStyle::Drift);
        assert!(!controls.bind_audio_channel0);
        assert_eq!(controls.recipe_strength_percent, 23);
        controls.validate(mode, recipe).unwrap();
        let (_, _, dormant) = resolve(&global, &Override::default());
        assert_eq!(dormant.visual_style, AudioVisualStyle::Blend);
        assert!(dormant.bind_audio_channel0);
    }

    #[test]
    fn invalid_preferences_are_not_silently_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("profile");
        crate::controller::private_dir(&dir).unwrap();
        let file = dir.join(Document::FILENAME);
        for bad in [
            "version=2",
            "version=1\nunknown=true",
            "version=1\n[shaders.'/test']\ntime_strength_percent=1001",
            "version=1\n[shaders.'relative']\ntime_reactive=true",
            "version=1\n[shaders.'/test']\nmic=true",
        ] {
            fs::write(&file, bad).unwrap();
            let mut store = Store::load(&dir);
            assert!(store.error().is_some());
            assert!(store.save_global(Global::default()).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), bad);
        }
        fs::File::create(&file)
            .unwrap()
            .set_len(papertoy_profile_store::MAX_DOCUMENT_BYTES as u64 + 1)
            .unwrap();
        assert!(Store::load(&dir).error().unwrap().contains("8 MiB"));
    }
}
