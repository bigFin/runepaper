// SPDX-License-Identifier: GPL-3.0-only
//! Audio widgets edit drafts only. Only Settings::apply queues playback.
use crate::{
    audio_preferences::{Global, Override},
    displays::choice,
    render_preferences::source_key,
    settings::{AudioEdit, Settings},
};
use papertoy_profile_store::{
    AudioControls, AudioMode, AudioRecipe, BeatClockSettings, DEFAULT_BEAT_CLOCK_PORT,
    MIN_BEAT_CLOCK_PORT,
};
use rune::{El, LiveRegion, TextEdit, Tx, col, row, text, tok::space};
use rune_kit::{Button, ButtonVariant, Checkbox, Kit, TextInput};
use std::{collections::BTreeMap, path::Path};

pub(crate) struct BeatClockDraft {
    pub enabled: bool,
    pub port: TextEdit,
}

impl Default for BeatClockDraft {
    fn default() -> Self {
        Self::from(BeatClockSettings::default())
    }
}

impl From<BeatClockSettings> for BeatClockDraft {
    fn from(settings: BeatClockSettings) -> Self {
        Self {
            enabled: settings.enabled,
            port: TextEdit::new(settings.port.to_string()),
        }
    }
}

impl BeatClockDraft {
    pub(crate) fn settings(&self) -> Result<BeatClockSettings, &'static str> {
        let raw = self.port.text.trim();
        let parsed = if raw.is_empty() {
            Ok(DEFAULT_BEAT_CLOCK_PORT)
        } else {
            raw.parse::<u16>()
                .ok()
                .filter(|&port| {
                    port >= MIN_BEAT_CLOCK_PORT && raw.bytes().all(|b| b.is_ascii_digit())
                })
                .ok_or("Beat clock port must be a whole number from 1024 to 65535.")
        };
        if self.enabled {
            Ok(BeatClockSettings {
                enabled: true,
                port: parsed?,
            })
        } else {
            Ok(BeatClockSettings {
                enabled: false,
                port: parsed.unwrap_or(DEFAULT_BEAT_CLOCK_PORT),
            })
        }
    }
}

pub(crate) fn beat_clock_row(
    k: &Kit,
    draft: &BeatClockDraft,
    key_prefix: &'static str,
    on_toggle: fn(&mut Settings),
    on_edit: fn(&mut Settings) -> &mut TextEdit,
    on_change: fn(&mut Settings, &mut Tx),
) -> El {
    let toggle = Checkbox::new(draft.enabled)
        .label("Beat clock (Artery / Ableton PAPERBEAT/1)")
        .on_toggle(on_toggle)
        .build(k)
        .key(format!("{key_prefix}-beat-clock-enabled"));
    let mut line = row()
        .flex_wrap()
        .items_center()
        .gap(space::S2)
        .child(toggle);
    if draft.enabled {
        line = line
            .child(text("Port").font(k.ty.ui).color(k.c.text_base))
            .child(
                TextInput::new(&draft.port)
                    .label("Beat clock UDP port")
                    .width(Some(88.))
                    .placeholder("41920")
                    .on_edit(on_edit)
                    .on_change(on_change)
                    .build(k)
                    .key(format!("{key_prefix}-beat-clock-port")),
            );
    }
    line
}

#[derive(Default)]
pub struct Editor {
    expanded: Option<String>,
    drafts: BTreeMap<String, Draft>,
}

impl Editor {
    pub(super) fn clear_modes(&mut self) {
        for draft in self.drafts.values_mut() {
            draft.choices.audio = None;
            draft.choices.all_apps = false;
            draft.audio_app = TextEdit::default();
        }
    }

    pub(super) fn clear_effects(&mut self) {
        for draft in self.drafts.values_mut() {
            let app = std::mem::take(&mut draft.audio_app);
            *draft = Override {
                audio: draft.choices.audio,
                all_apps: draft.choices.all_apps,
                ..Default::default()
            }
            .into();
            draft.audio_app = app;
        }
    }
}

pub struct Draft {
    choices: Override,
    pub(super) audio_app: TextEdit,
    time: TextEdit,
    visual: TextEdit,
    glow: TextEdit,
    notice: String,
}

impl Default for Draft {
    fn default() -> Self {
        AudioControls::default().into()
    }
}

impl From<AudioControls> for Draft {
    fn from(c: AudioControls) -> Self {
        Override {
            time_reactive: Some(c.time_reactive),
            visual_reactive: Some(c.visual_reactive),
            time_strength_percent: Some(c.time_strength_percent),
            visual_strength_percent: Some(c.visual_strength_percent),
            recipe_strength_percent: Some(c.recipe_strength_percent),
            visual_style: Some(c.visual_style),
            bind_audio_channel0: Some(c.bind_audio_channel0),
            ..Default::default()
        }
        .into()
    }
}

impl From<Override> for Draft {
    fn from(choices: Override) -> Self {
        let field = |v: Option<u16>| TextEdit::new(v.map(|n| n.to_string()).unwrap_or_default());
        Self {
            time: field(choices.time_strength_percent),
            visual: field(choices.visual_strength_percent),
            glow: field(choices.recipe_strength_percent.map(u16::from)),
            audio_app: TextEdit::new(choices.audio_app.clone().unwrap_or_default()),
            choices,
            notice: String::new(),
        }
    }
}

fn percent(field: &TextEdit, max: u16) -> Result<Option<u16>, &'static str> {
    let raw = field.text.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<u16>()
        .ok()
        .filter(|n| *n <= max && raw.bytes().all(|b| b.is_ascii_digit()))
        .map(Some)
        .ok_or(if max == 100 {
            "Enter a whole playback effect strength from 0 to 100%."
        } else {
            "Enter whole time and visual strengths from 0 to 1000%."
        })
}

impl Draft {
    pub(super) fn has_global_response(&self) -> bool {
        self.choices.time_reactive == Some(true)
            || self.choices.visual_reactive == Some(true)
            || self.choices.bind_audio_channel0 == Some(true)
    }

    fn item(&self) -> Result<Override, &'static str> {
        Ok(Override {
            time_strength_percent: percent(&self.time, 1000)?,
            visual_strength_percent: percent(&self.visual, 1000)?,
            recipe_strength_percent: percent(&self.glow, 100)?.map(|n| n as u8),
            audio_app: crate::audio_app::name(
                self.choices.audio.unwrap_or(AudioMode::SystemPlayback),
                &self.audio_app,
            ),
            ..self.choices.clone()
        })
    }

    fn item_for(&self, path: &Path) -> Result<Override, &'static str> {
        let mut item = self.item()?;
        if crate::bundle::path(path) {
            item.bind_audio_channel0 = None;
        }
        Ok(item)
    }

    pub fn global(
        &self,
        audio: AudioMode,
        recipe: AudioRecipe,
        beat_clock: BeatClockSettings,
    ) -> Result<Global, &'static str> {
        let time_reactive = self.choices.time_reactive.unwrap_or(false);
        let visual_reactive = self.choices.visual_reactive.unwrap_or(false);
        let defaults = AudioControls::default();
        let reactive = audio != AudioMode::Off || beat_clock.enabled;
        // Keep valid dormant values for items that opt in. Never block Apply
        // on an unfinished edit that is hidden after switching a response off.
        let value = |field, max, enabled, fallback| {
            let parsed = percent(field, max);
            if reactive && enabled {
                parsed?.ok_or("Enter a whole percentage for each enabled audio strength.")
            } else {
                Ok(parsed.ok().flatten().unwrap_or(fallback))
            }
        };
        Ok(Global {
            audio,
            audio_app: crate::audio_app::name(audio, &self.audio_app),
            recipe,
            controls: AudioControls {
                time_reactive,
                visual_reactive,
                time_strength_percent: value(
                    &self.time,
                    1000,
                    time_reactive,
                    defaults.time_strength_percent,
                )?,
                visual_strength_percent: value(
                    &self.visual,
                    1000,
                    visual_reactive,
                    defaults.visual_strength_percent,
                )?,
                recipe_strength_percent: value(
                    &self.glow,
                    100,
                    recipe != AudioRecipe::ShaderOnly,
                    defaults.recipe_strength_percent.into(),
                )? as u8,
                visual_style: self.choices.visual_style.unwrap_or_default(),
                bind_audio_channel0: self.choices.bind_audio_channel0.unwrap_or_default(),
            },
            beat_clock,
        })
    }

    pub(super) fn set_recipe_strength(&mut self, strength: u8) {
        self.choices.recipe_strength_percent = Some(strength);
        self.glow = TextEdit::new(strength.to_string());
    }
}

impl Settings {
    pub fn load_audio(&mut self, global: Global) {
        self.audio = global.audio;
        self.recipe = global.recipe;
        self.audio_draft = global.controls.into();
        self.audio_draft.audio_app = TextEdit::new(global.audio_app.unwrap_or_default());
        self.beat_clock = global.beat_clock.into();
    }

    fn selected_audio_key(&self) -> Option<&str> {
        source_key(self.selected()?)
    }

    pub(super) fn draft_audio_mode(&self) -> AudioMode {
        self.selected_audio_key()
            .and_then(|key| match self.audio_editor.drafts.get(key) {
                Some(draft) => draft.choices.audio,
                None if !self.per_monitor => self.audio_preferences.item(Path::new(key)).audio,
                None => None,
            })
            .unwrap_or(self.audio)
    }

    fn audio_choices(
        &self,
        path: Option<&Path>,
        live: bool,
    ) -> Result<(Global, Option<Override>), String> {
        let beat_clock = if live {
            self.beat_clock.settings()?
        } else {
            // A synthetic preview or WAV export can still use the selected
            // effects, but must never consult or listen on the live port.
            BeatClockSettings {
                enabled: self.beat_clock.enabled,
                ..Default::default()
            }
        };
        let global = self
            .audio_draft
            .global(self.audio, self.recipe, beat_clock)?;
        let item = path
            .and_then(|path| {
                source_key(path)
                    .and_then(|key| self.audio_editor.drafts.get(key))
                    .map(|draft| draft.item_for(path))
            })
            .transpose()
            .map_err(|why| format!("Shader audio overrides: {why}"))?;
        Ok((global, item))
    }

    fn effective_item(&self, path: Option<&Path>, item: Option<Override>) -> Override {
        item.or_else(|| {
            (!self.per_monitor)
                .then(|| path.map(|p| self.audio_preferences.item(p)))
                .flatten()
        })
        .unwrap_or_default()
    }

    fn resolve_choices(
        path: Option<&Path>,
        global: &Global,
        item: &Override,
    ) -> (AudioMode, AudioRecipe, AudioControls) {
        let (mode, recipe, mut controls) = crate::audio_preferences::resolve(global, item);
        if path.is_some_and(crate::bundle::path) {
            controls.bind_audio_channel0 = false;
        }
        (mode, recipe, controls)
    }

    // Community, remote and new documents have no Local override. Never
    // borrow the selection behind their workspace or persist a preview edit.
    pub(super) fn preview_draft(
        &self,
        path: Option<&Path>,
    ) -> Result<(AudioMode, AudioRecipe, AudioControls, u8), String> {
        let (global, item) = self.audio_choices(path, false)?;
        let item = self.effective_item(path, item);
        let (mode, recipe, controls) = Self::resolve_choices(path, &global, &item);
        Ok((mode, recipe, controls, self.brightness.percent()?))
    }

    pub(super) fn monitor_audio_for_apply(
        &self,
        path: Option<&Path>,
    ) -> Result<
        (
            AudioMode,
            AudioRecipe,
            AudioControls,
            BeatClockSettings,
            Option<String>,
        ),
        String,
    > {
        let (global, item) = self.audio_choices(path, true)?;
        let item = self.effective_item(path, item);
        let (mode, recipe, controls) = Self::resolve_choices(path, &global, &item);
        let app = crate::audio_preferences::resolve_app(&global, &item);
        papertoy_profile_store::validate_audio_app(mode, app.as_deref())?;
        Ok((mode, recipe, controls, global.beat_clock, app))
    }

    pub(super) fn save_audio_for_apply(
        &mut self,
    ) -> Result<
        (
            AudioMode,
            AudioRecipe,
            AudioControls,
            BeatClockSettings,
            Option<String>,
        ),
        String,
    > {
        let path = self
            .selected()
            .cloned()
            .ok_or("Choose a shader before applying audio settings.")?;
        let (global, item) = self.audio_choices(Some(&path), true)?;
        let effective = self.effective_item(Some(&path), item.clone());
        let (mode, recipe, controls) = Self::resolve_choices(Some(&path), &global, &effective);
        let app = crate::audio_preferences::resolve_app(&global, &effective);
        papertoy_profile_store::validate_audio_app(mode, app.as_deref())?;
        let beat_clock = global.beat_clock;
        if let Some(item) = item {
            self.audio_preferences.save_with_item(global, &path, item)?;
        } else {
            self.audio_preferences.save_global(global)?;
        }
        Ok((mode, recipe, controls, beat_clock, app))
    }
}

fn edit<'a>(s: &'a mut Settings, key: Option<&str>) -> &'a mut Draft {
    if let Some(key) = key {
        let draft = s
            .audio_editor
            .drafts
            .get_mut(key)
            .expect("mounted audio draft");
        draft.notice.clear();
        draft
    } else {
        &mut s.audio_draft
    }
}

fn options<T: Copy + Eq + 'static, const N: usize>(
    k: &Kit,
    key: Option<&str>,
    label: &'static str,
    current: Option<T>,
    values: [(&'static str, T); N],
    set: fn(&mut Override, Option<T>),
) -> El {
    let mut buttons = row().flex_wrap().gap(space::S1);
    for (name, value) in key
        .map(|_| ("Inherit", None))
        .into_iter()
        .chain(values.map(|(name, v)| (name, Some(v))))
    {
        let path = key.map(str::to_owned);
        buttons = buttons.child(
            choice(k, name, current == value, move |s| {
                let draft = edit(s, path.as_deref());
                let choices = &mut draft.choices;
                let before = choices.audio;
                let before_recipe = choices.recipe;
                set(choices, value);
                if choices.audio != before
                    && choices
                        .audio
                        .is_some_and(|mode| mode != AudioMode::SystemPlayback)
                {
                    draft.audio_app = TextEdit::default();
                    choices.all_apps = false;
                }
                if before_recipe != choices.recipe
                    && let Some(strength) =
                        choices.recipe.and_then(AudioRecipe::new_recipe_strength)
                {
                    choices.recipe_strength_percent = Some(strength);
                    draft.glow = TextEdit::new(strength.to_string());
                }
                let field = if choices.audio != before {
                    AudioEdit::Mode
                } else {
                    AudioEdit::Effects
                };
                s.mark_audio_edit(field);
                s.refresh_test_beat();
            })
            .label(format!("{label}: {name}"))
            .key(format!("audio-{label}:{name}")),
        );
    }
    row()
        .flex_wrap()
        .items_center()
        .gap(space::S1)
        .child(text(label).font(k.ty.ui).color(k.c.text_base))
        .child(buttons)
}

fn strength(
    k: &Kit,
    key: Option<&str>,
    label: &'static str,
    field: &TextEdit,
    access: fn(&mut Draft) -> &mut TextEdit,
) -> El {
    let path = key.map(str::to_owned);
    let changed = path.clone();
    row()
        .flex_wrap()
        .items_center()
        .gap(space::S2)
        .child(text(label).font(k.ty.ui).color(k.c.text_base))
        .child(
            TextInput::new(field)
                .label(label)
                .width(Some(92.))
                .placeholder(if key.is_some() { "Inherit" } else { "%" })
                .on_edit(move |s: &mut Settings| match path.as_deref() {
                    Some(p) => access(s.audio_editor.drafts.get_mut(p).unwrap()),
                    None => access(&mut s.audio_draft),
                })
                .on_change(move |s: &mut Settings, _| {
                    edit(s, changed.as_deref());
                    s.mark_audio_edit(AudioEdit::Effects);
                    s.refresh_test_beat();
                })
                .build(k)
                .key(format!("audio-{label}")),
        )
}

fn modulation(k: &Kit, key: Option<&str>, draft: &Draft) -> El {
    let switches = [("Off", false), ("On", true)];
    let time = row()
        .items_center()
        .flex_wrap()
        .gap(space::S2)
        .child(options(
            k,
            key,
            "Time response",
            draft.choices.time_reactive,
            switches,
            |c, v| c.time_reactive = v,
        ))
        .children(
            (key.is_some() || draft.choices.time_reactive == Some(true)).then(|| {
                strength(k, key, "Time strength (0–1000%)", &draft.time, |d| {
                    &mut d.time
                })
            }),
        );
    let visual_active = key.is_some() || draft.choices.visual_reactive == Some(true);
    let visual = row()
        .items_center()
        .flex_wrap()
        .gap(space::S2)
        .child(options(
            k,
            key,
            "Visual response",
            draft.choices.visual_reactive,
            switches,
            |c, v| c.visual_reactive = v,
        ))
        .children(visual_active.then(|| {
            strength(k, key, "Visual strength (0–1000%)", &draft.visual, |d| {
                &mut d.visual
            })
        }));
    col()
        .gap(space::S2)
        .child(time)
        .child(visual)
        .children(visual_active.then(|| {
            options(
                k,
                key,
                "Visual style",
                draft.choices.visual_style,
                crate::audio_preferences::VISUAL_STYLES,
                |c, v| c.visual_style = v,
            )
        }))
}

fn effect_strength(k: &Kit, key: Option<&str>, draft: &Draft) -> El {
    strength(
        k,
        key,
        "Playback effect strength (0–100%)",
        &draft.glow,
        |d| &mut d.glow,
    )
}

fn channel(k: &Kit, key: Option<&str>, draft: &Draft) -> El {
    options(
        k,
        key,
        "Bind audio to channel 0 (GLSL only)",
        draft.choices.bind_audio_channel0,
        [("Off", false), ("On", true)],
        |c, v| c.bind_audio_channel0 = v,
    )
}

pub fn global_effect(s: &Settings, k: &Kit) -> Option<El> {
    (s.recipe != AudioRecipe::ShaderOnly).then(|| effect_strength(k, None, &s.audio_draft))
}

pub fn global_modulation(s: &Settings, k: &Kit) -> El {
    modulation(k, None, &s.audio_draft)
}

pub fn global_channel(s: &Settings, k: &Kit) -> El {
    channel(k, None, &s.audio_draft)
}

fn toggle(s: &mut Settings, key: &str) {
    let editor = &mut s.audio_editor;
    if editor.expanded.as_deref() == Some(key) {
        editor.expanded = None;
    } else {
        editor.drafts.entry(key.into()).or_insert_with(|| {
            if s.per_monitor {
                Override::default().into()
            } else {
                s.audio_preferences.item(Path::new(key)).into()
            }
        });
        editor.expanded = Some(key.into());
    }
}

fn save(s: &mut Settings, key: &str, reset: bool) {
    if s.selected_audio_key() != Some(key) {
        return;
    }
    if reset {
        s.mark_audio_edit(AudioEdit::Mode);
        s.mark_audio_edit(AudioEdit::Effects);
    }
    let draft = s.audio_editor.drafts.get_mut(key).unwrap();
    let item = if reset {
        Ok(Override::default())
    } else {
        draft.item_for(Path::new(key))
    };
    draft.notice = match item
        .map_err(String::from)
        .and_then(|item| s.audio_preferences.save_item(Path::new(key), item))
    {
        Ok(()) if reset => {
            *draft = Override::default().into();
            "Inheriting audio defaults. Wallpaper unchanged.".into()
        }
        Ok(()) => "Audio overrides saved. Wallpaper unchanged.".into(),
        Err(err) => err,
    };
    s.refresh_test_beat();
}

pub fn item_view(s: &Settings, k: &Kit) -> Option<El> {
    if !s.supports_wallpaper_audio {
        return None;
    }
    let key = s.selected_audio_key()?;
    let expanded = s.audio_editor.expanded.as_deref() == Some(key);
    let path = key.to_owned();
    let mut panel = col()
        .w_full()
        .gap(space::S2)
        .key(format!("shader-audio:{key}"))
        .child(
            Button::new("Shader audio overrides")
                .variant(ButtonVariant::GhostMuted)
                .on_press_tx(move |s: &mut Settings, _| toggle(s, &path))
                .build(k)
                .press_on_return()
                .expanded(expanded)
                .justify_start()
                .key("shader-audio-overrides"),
        );
    if !expanded {
        return Some(panel);
    }
    let draft = &s.audio_editor.drafts[key];
    panel = panel
        .child(
            text("Blank strengths inherit Settings defaults. Changes take effect on Apply.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(options(
            k,
            Some(key),
            "Mode",
            draft.choices.audio,
            crate::audio_preferences::MODES,
            |c, v| c.audio = v,
        ))
        .children(
            (draft.choices.audio.unwrap_or(s.audio) == AudioMode::SystemPlayback).then(|| {
                let path = key.to_owned();
                let edit_path = path.clone();
                let changed_path = path.clone();
                let inherited = s.audio_draft.audio_app.text.as_str();
                let help = if draft.choices.all_apps
                    || !draft.audio_app.text.is_empty()
                    || inherited.is_empty()
                {
                    "Set a playback app for this shader, or clear to use all apps.".to_owned()
                } else {
                    format!("Inheriting playback app: {inherited}")
                };
                col()
                    .gap(space::S1)
                    .child(text(help).font(k.ty.ui).color(k.c.text_muted).wrap())
                    .child(crate::audio_app::picker(
                        s,
                        k,
                        "shader-audio-app",
                        &draft.audio_app,
                        move |s| &mut edit(s, Some(&edit_path)).audio_app,
                        move |s| {
                            let draft = edit(s, Some(&changed_path));
                            draft.choices.all_apps = draft.audio_app.text.is_empty();
                            s.mark_audio_edit(AudioEdit::Mode);
                        },
                    ))
                    .child(
                        Button::new("Inherit playback app")
                            .on_press(move |s: &mut Settings| {
                                let draft = edit(s, Some(&path));
                                draft.audio_app = TextEdit::default();
                                draft.choices.all_apps = false;
                                s.mark_audio_edit(AudioEdit::Mode);
                            })
                            .build(k)
                            .key("shader-audio-app-inherit")
                            .press_on_return(),
                    )
            }),
        )
        .child(options(
            k,
            Some(key),
            "Playback effect",
            draft.choices.recipe,
            crate::audio_preferences::RECIPES,
            |c, v| c.recipe = v,
        ))
        .child(effect_strength(k, Some(key), draft))
        .child(modulation(k, Some(key), draft))
        .children((!crate::bundle::path(Path::new(key))).then(|| channel(k, Some(key), draft)));
    let mut actions = row().flex_wrap().gap(space::S2);
    for (name, reset) in [("Save audio overrides", false), ("Reset to defaults", true)] {
        let path = key.to_owned();
        actions = actions.child(
            Button::new(name)
                .on_press_tx(move |s: &mut Settings, tx| {
                    save(s, &path, reset);
                    tx.scroll_into_view("audio-override-status");
                })
                .build(k)
                .press_on_return()
                .key(name),
        );
    }
    Some(
        panel.child(actions).child(
            text(&draft.notice)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap()
                .live_region(LiveRegion::Polite)
                .key("audio-override-status"),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        audio_preferences::Store,
        catalog::Listing,
        controller::{Action, Job, Report, ShaderSource},
    };
    use papertoy_profile_store::{ConfirmedProfile, DisplayTarget};
    use rune::{Env, Key, KeyEvent, Runtime, Tx};
    use std::sync::mpsc::{self, Receiver};

    const A: &str = "/one/test.glsl";
    const B: &str = "/two/test.glsl";

    fn fixture(dir: &Path) -> (Settings, Receiver<Job>) {
        let (worker, jobs) = mpsc::sync_channel(4);
        let mut s = Settings {
            generation: 1,
            worker: Some(worker),
            output: Some(DisplayTarget::All),
            audio: AudioMode::SystemPlayback,
            supports_wallpaper_audio: true,
            audio_preferences: Store::load(dir),
            ..Default::default()
        };
        s.refresh(std::sync::Arc::new(Listing {
            files: vec![A.into(), B.into()],
            ..Default::default()
        }));
        s.choose_shader(A.into());
        (s, jobs)
    }

    #[test]
    fn preview_resolves_unsaved_overrides_without_changing_off_or_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("preferences");
        let (mut s, jobs) = fixture(&dir);
        s.audio = AudioMode::Off;
        s.audio_draft.choices.bind_audio_channel0 = Some(true);
        s.brightness.0 = TextEdit::new("61");
        toggle(&mut s, A);
        let d = edit(&mut s, Some(A));
        d.choices.audio = Some(AudioMode::Microphone);
        d.choices.recipe = Some(AudioRecipe::HeatShift);
        d.glow = TextEdit::new("55");
        let (mode, recipe, controls, gain) = s.preview_draft(Some(Path::new(A))).unwrap();
        assert_eq!(
            (mode, recipe, gain),
            (AudioMode::Microphone, AudioRecipe::HeatShift, 61)
        );
        assert!(controls.bind_audio_channel0);
        assert_eq!(controls.recipe_strength_percent, 55);
        for path in [None, Some(Path::new(B))] {
            assert_eq!(
                s.preview_draft(path).unwrap(),
                (
                    AudioMode::Off,
                    AudioRecipe::ShaderOnly,
                    AudioControls::default(),
                    61
                )
            );
        }
        assert_eq!(s.audio, AudioMode::Off);
        assert!(!dir.exists() && jobs.try_recv().is_err());
    }

    fn apply(s: &mut Settings, jobs: &Receiver<Job>, path: &str, confirmed: bool) -> Vec<String> {
        s.apply(&mut Tx::default());
        let Job(
            id,
            Action::Apply(
                source,
                selected_output,
                render,
                audio,
                recipe,
                audio_controls,
                beat_clock,
                overrides,
                _,
                brightness,
            ),
            _,
        ) = jobs.try_recv().unwrap()
        else {
            panic!("expected Apply")
        };
        match source {
            ShaderSource::Library(p) => {
                assert!(!confirmed);
                assert_eq!(p, Path::new(path));
            }
            ShaderSource::Confirmed => assert!(confirmed),
            ShaderSource::Imported(..)
            | ShaderSource::ConfirmedOn(_)
            | ShaderSource::SharedSnapshot(_)
            | ShaderSource::Favorite(_)
            | ShaderSource::CommunityFavorite(..)
            | ShaderSource::CommunityBundle(..) => panic!("unexpected source"),
        }
        let args = crate::wire::launch_args(&ConfirmedProfile {
            selected_output,
            render,
            overrides,
            engine: papertoy_profile_store::Engine::PaperToy {
                content: papertoy_profile_store::PaperToyContent::Glsl {
                    shader_path: path.into(),
                    shader_source: "saved".into(),
                },
                brightness,
                audio: papertoy_profile_store::AudioSettings {
                    mode: audio,
                    audio_app: None,
                    recipe,
                    controls: audio_controls,
                    beat_clock,
                },
            },
        })
        .unwrap();
        s.report(Report {
            id,
            confirmed_apply: Some(id),
            ..Default::default()
        });
        args
    }

    #[test]
    fn apply_uses_only_the_selected_draft_and_clears_all_inherit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private");
        let (mut s, jobs) = fixture(&dir);
        toggle(&mut s, A);
        edit(&mut s, Some(A)).choices.audio = Some(AudioMode::Off);
        s.choose_shader(B.into());
        toggle(&mut s, B);
        edit(&mut s, Some(B)).choices.time_reactive = Some(true);
        s.choose_shader(A.into());
        toggle(&mut s, A);
        assert_eq!(s.draft_audio_mode(), AudioMode::Off);
        assert_eq!(
            apply(&mut s, &jobs, A, false),
            ["--all-displays", "--no-audio"]
        );
        let prefs = Store::load(&dir);
        assert_eq!(prefs.global().unwrap().audio, AudioMode::SystemPlayback);
        assert_eq!(prefs.item(Path::new(A)).audio, Some(AudioMode::Off));
        assert_eq!(prefs.item(Path::new(B)), Override::default());
        s.choose_shader(B.into());
        toggle(&mut s, B);
        assert_eq!(
            apply(&mut s, &jobs, B, false),
            [
                "--all-displays",
                "--audio-reactive",
                "--audio-time-reactive",
                "--audio-time-strength",
                "1.35"
            ]
        );
        s.choose_shader(A.into());
        toggle(&mut s, A);
        edit(&mut s, Some(A)).choices.audio = None;
        assert_eq!(s.draft_audio_mode(), AudioMode::SystemPlayback);
        assert_eq!(
            apply(&mut s, &jobs, A, false),
            ["--all-displays", "--audio-reactive"]
        );
        let prefs = Store::load(&dir);
        assert_eq!(prefs.item(Path::new(A)), Override::default());
        assert_eq!(prefs.item(Path::new(B)).time_reactive, Some(true));
    }

    #[test]
    fn bundle_overrides_hide_channel0_and_normalize_it_without_changing_glsl_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private");
        let (mut s, _) = fixture(&dir);
        let bundle = "/one/Feedback.ptbundle";
        s.choose_shader(bundle.into());
        s.audio_draft.choices.bind_audio_channel0 = Some(true);
        s.audio_preferences
            .save_item(
                Path::new(bundle),
                Override {
                    bind_audio_channel0: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        // Check the unopened override, then check the expanded UI and save path.
        assert!(!s.save_audio_for_apply().unwrap().2.bind_audio_channel0);
        toggle(&mut s, bundle);
        let mut rt = Runtime::new(
            s,
            |s, _| item_view(s, crate::appearance::kit(true, false)).unwrap(),
            (760., 900.),
            Env::new(true, 1.),
        );
        rt.frame(0.);
        assert!(rt.find("audio-Time response:On").is_some());
        assert!(rt.accessibility_tree().nodes.iter().all(|(_, n)| {
            !n.label()
                .is_some_and(|label| label.contains("Bind audio to channel 0"))
        }));
        assert!(
            !rt.state
                .save_audio_for_apply()
                .unwrap()
                .2
                .bind_audio_channel0
        );
        let prefs = Store::load(&dir);
        assert_eq!(prefs.item(Path::new(bundle)).bind_audio_channel0, None);
        assert!(prefs.global().unwrap().controls.bind_audio_channel0);
        rt.state.choose_shader(A.into());
        assert!(
            rt.state
                .save_audio_for_apply()
                .unwrap()
                .2
                .bind_audio_channel0
        );
    }

    #[test]
    fn invalid_item_blocks_apply_before_any_write_or_job() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private");
        let (mut s, jobs) = fixture(&dir);
        toggle(&mut s, A);
        edit(&mut s, Some(A)).time = TextEdit::new("invalid");
        s.apply(&mut Tx::default());
        assert!(s.status.contains("0 to 1000%"), "{}", s.status);
        assert!(matches!(jobs.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(!dir.exists());
    }

    #[test]
    fn changed_preferences_block_apply_without_partial_write() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private");
        let (mut s, jobs) = fixture(&dir);
        toggle(&mut s, A);
        edit(&mut s, Some(A)).choices.audio = Some(AudioMode::Off);
        let other = Override {
            time_reactive: Some(true),
            ..Default::default()
        };
        Store::load(&dir)
            .save_item(Path::new(B), other.clone())
            .unwrap();
        s.apply(&mut Tx::default());
        assert!(s.status.contains("changed outside"), "{}", s.status);
        assert!(matches!(jobs.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let prefs = Store::load(&dir);
        assert_eq!(prefs.global(), None);
        assert_eq!(prefs.item(Path::new(A)), Override::default());
        assert_eq!(prefs.item(Path::new(B)), other);
    }

    #[test]
    fn missing_confirmed_source_still_allows_reset_before_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private");
        let path = tmp.path().join("gone.glsl");
        std::fs::write(&path, "saved").unwrap();
        let (mut s, jobs) = fixture(&dir);
        s.audio = AudioMode::Off;
        s.audio_preferences
            .save_item(
                &path,
                Override {
                    audio: Some(AudioMode::SystemPlayback),
                    ..Default::default()
                },
            )
            .unwrap();
        s.draft_explicit = false;
        s.report(Report {
            id: 1,
            restored: Some((
                DisplayTarget::All,
                Default::default(),
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                path.clone(),
            )),
            ..Default::default()
        });
        std::fs::remove_file(&path).unwrap();
        assert!(s.available().is_none());
        let key = path.to_str().unwrap();
        assert!(item_view(&s, crate::appearance::kit(true, false)).is_some());
        toggle(&mut s, key);
        assert_eq!(
            s.audio_editor.drafts[key].choices.audio,
            Some(AudioMode::SystemPlayback)
        );
        save(&mut s, key, true);
        assert_eq!(Store::load(&dir).item(&path), Override::default());
        assert_eq!(
            apply(&mut s, &jobs, key, true),
            ["--all-displays", "--no-audio"]
        );
    }

    #[test]
    fn response_choices_have_contextual_accessible_names_and_keyboard_activation() {
        let tmp = tempfile::tempdir().unwrap();
        let (s, jobs) = fixture(&tmp.path().join("private"));
        let mut rt = Runtime::new(
            s,
            |s, _| item_view(s, crate::appearance::kit(true, false)).unwrap(),
            (760., 900.),
            Env::new(true, 1.),
        );
        rt.frame(0.);
        let press = |rt: &mut Runtime<Settings>, key| {
            rt.key(KeyEvent {
                key,
                mods: Default::default(),
            });
            rt.frame(0.);
        };
        press(&mut rt, Key::Tab);
        assert_eq!(rt.presented_focus_key(), Some("shader-audio-overrides"));
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.audio_editor.expanded.as_deref(), Some(A));
        let tree = rt.accessibility_tree();
        for option in [
            "Inherit",
            "Off",
            "System playback",
            "Microphone",
            "System + Microphone",
        ] {
            let name = format!("Mode: {option}");
            assert!(rt.find(&format!("audio-Mode:{option}")).is_some());
            assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(&name)));
        }
        for response in ["Time response", "Visual response"] {
            for option in ["Inherit", "Off", "On"] {
                let name = format!("{response}: {option}");
                assert!(rt.find(&format!("audio-{response}:{option}")).is_some());
                assert!(
                    tree.nodes.iter().any(|(_, n)| n.label() == Some(&name)),
                    "missing {name}"
                );
            }
        }
        for _ in 0..crate::audio_preferences::RECIPES.len() + 16 {
            press(&mut rt, Key::Tab);
            if rt.presented_focus_key() == Some("audio-Time response:On") {
                break;
            }
        }
        assert_eq!(rt.presented_focus_key(), Some("audio-Time response:On"));
        press(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.audio_editor.drafts[A].choices.time_reactive,
            Some(true)
        );
        assert!(jobs.try_recv().is_err());
    }
}

#[test]
fn editing_browsing_saving_and_reset_never_queue_playback() {
    use crate::{audio_preferences::Store, catalog::Listing};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private");
    let (worker, jobs) = std::sync::mpsc::sync_channel(4);
    let mut s = Settings {
        worker: Some(worker),
        supports_wallpaper_audio: true,
        audio_preferences: Store::load(&dir),
        ..Default::default()
    };
    let (a, b) = ("/one/test.glsl", "/two/test.glsl");
    s.refresh(std::sync::Arc::new(Listing {
        files: vec![a.into(), b.into()],
        ..Default::default()
    }));
    s.choose_shader(a.into());
    s.audio = AudioMode::SystemPlayback;
    let global = edit(&mut s, None);
    global.choices.time_reactive = Some(true);
    global.time = TextEdit::new("1001");
    assert!(
        global
            .global(
                AudioMode::SystemPlayback,
                AudioRecipe::ShaderOnly,
                Default::default(),
            )
            .is_err()
    );
    global.time = TextEdit::new("255");
    toggle(&mut s, a);
    let draft = edit(&mut s, Some(a));
    draft.choices.visual_reactive = Some(true);
    draft.visual = TextEdit::new("0");
    draft.glow = TextEdit::new("101");
    save(&mut s, a, false);
    assert!(!dir.exists());
    edit(&mut s, Some(a)).glow = TextEdit::new("20");
    save(&mut s, a, false);
    let prefs = Store::load(&dir);
    assert_eq!(prefs.global(), None);
    assert_eq!(prefs.item(Path::new(a)).visual_strength_percent, Some(0));
    s.choose_shader(b.into());
    toggle(&mut s, b);
    assert_eq!(
        s.audio_editor.drafts[b].item().unwrap(),
        Override::default()
    );
    save(&mut s, a, true);
    assert_eq!(
        s.audio_preferences
            .item(Path::new(a))
            .recipe_strength_percent,
        Some(20)
    );
    s.choose_shader(a.into());
    save(&mut s, a, true);
    assert_eq!(Store::load(&dir).item(Path::new(a)), Override::default());
    assert!(matches!(
        jobs.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
}
