use super::*;
use papertoy_profile_store::{DropNumber, DropPreset, DropSettings};

const AUDIO: [AudioMode; 3] = [
    AudioMode::Off,
    AudioMode::SystemPlayback,
    AudioMode::Microphone,
];

pub(crate) struct DropDraft {
    preset: usize,
    path: rune::TextEdit,
    deck_b: rune::TextEdit,
    blend: usize,
    kaleidoscope: usize,
    weight: rune::TextEdit,
    hue: rune::TextEdit,
    saturation: rune::TextEdit,
    brightness: rune::TextEdit,
    duration: rune::TextEdit,
    beat: rune::TextEdit,
    rate: rune::TextEdit,
    audio: usize,
    pub(super) output: DisplayTarget,
    pub(super) touched: bool,
}

impl Default for DropDraft {
    fn default() -> Self {
        Self::with_output(None)
    }
}

impl DropDraft {
    pub(crate) fn with_output(output: Option<DisplayTarget>) -> Self {
        Self::from_profile(ConfirmedProfile {
            selected_output: output.unwrap_or(DisplayTarget::All),
            render: Default::default(),
            overrides: Default::default(),
            engine: Engine::Drop {
                settings: DropSettings::default(),
            },
        })
        .expect("default MilkDrop profile")
    }

    pub(super) fn from_profile(profile: ConfirmedProfile) -> Option<Self> {
        let Engine::Drop { settings } = profile.engine else {
            return None;
        };
        let (preset, path) = match settings.preset {
            DropPreset::Bundled {} => (0, String::new()),
            DropPreset::File { path } => (1, path),
            DropPreset::Directory { path } => (2, path),
        };
        let number = |value: DropNumber| rune::TextEdit::new(value.to_string());
        Some(Self {
            preset,
            path: rune::TextEdit::new(path),
            deck_b: rune::TextEdit::new(settings.deck_b.unwrap_or_default()),
            blend: crate::drop::BLENDS
                .iter()
                .position(|&v| v == settings.blend_mode)?,
            kaleidoscope: crate::drop::KALEIDOSCOPES
                .iter()
                .position(|&v| v == settings.kaleidoscope)?,
            weight: number(settings.blend_weight),
            hue: number(settings.hue_shift),
            saturation: number(settings.saturation),
            brightness: number(settings.brightness),
            duration: number(settings.preset_duration),
            beat: number(settings.beat_sensitivity),
            rate: rune::TextEdit::new(
                profile
                    .render
                    .fps_cap
                    .map_or_else(String::new, |n| n.to_string()),
            ),
            audio: AUDIO.iter().position(|&v| v == settings.audio)?,
            output: profile.selected_output,
            touched: false,
        })
    }

    pub(super) fn audio(&self) -> AudioMode {
        AUDIO[self.audio]
    }

    pub(super) fn set_audio(&mut self, mode: AudioMode) {
        self.audio = AUDIO
            .iter()
            .position(|&value| value == mode)
            .expect("validated MilkDrop audio mode");
    }

    pub(super) fn engine(&self, silent: bool) -> Result<Engine, String> {
        let number = |edit: &rune::TextEdit, label: &str| {
            edit.text
                .trim()
                .parse::<f64>()
                .ok()
                .and_then(|v| DropNumber::try_from(v).ok())
                .ok_or_else(|| format!("Enter a finite number for {label}."))
        };
        let path = || self.path.text.clone();
        let settings = DropSettings {
            preset: match self.preset {
                1 => DropPreset::File { path: path() },
                2 => DropPreset::Directory { path: path() },
                _ => DropPreset::Bundled {},
            },
            deck_b: (!self.deck_b.text.is_empty()).then(|| self.deck_b.text.clone()),
            blend_mode: crate::drop::BLENDS[self.blend],
            blend_weight: number(&self.weight, "blend weight")?,
            kaleidoscope: crate::drop::KALEIDOSCOPES[self.kaleidoscope],
            hue_shift: number(&self.hue, "hue")?,
            saturation: number(&self.saturation, "saturation")?,
            brightness: number(&self.brightness, "brightness")?,
            preset_duration: number(&self.duration, "preset duration")?,
            beat_sensitivity: number(&self.beat, "beat sensitivity")?,
            audio: if silent { AudioMode::Off } else { self.audio() },
        };
        settings.validate()?;
        Ok(Engine::Drop { settings })
    }

    pub(crate) fn profile(&self) -> Result<ConfirmedProfile, String> {
        let fps_cap = if self.rate.text.is_empty() {
            None
        } else {
            Some(
                self.rate
                    .text
                    .parse()
                    .map_err(|_| "Enter a whole FPS cap from 1 to 240.")?,
            )
        };
        let profile = ConfirmedProfile {
            engine: self.engine(false)?,
            selected_output: self.output.clone(),
            render: RenderPreferences {
                fps_cap,
                ..Default::default()
            },
            overrides: Default::default(),
        };
        profile.validate()?;
        Ok(profile)
    }
}

pub(super) fn choice(s: &Settings, k: &Kit) -> El {
    let active = s.workspace == Workspace::Drop;
    Button::new("MilkDrop")
        .variant(if active {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .pressed(active)
        .on_press(|s: &mut Settings| s.switch_workspace(Workspace::Drop))
        .build(k)
        .key("drop-native")
        .press_on_return()
}

fn edited(s: &mut Settings, preview: bool) {
    s.drop_draft.touched = true;
    s.invalidate_microphone_prompt();
    if preview {
        s.request_preview();
    }
}

pub(super) fn library(s: &Settings, k: &Kit) -> El {
    let d = &s.drop_draft;
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    col()
        .min_w(0.)
        .gap(space::S2)
        .child(library_source(s, k))
        .child(native_sources(s, k))
        .child(caption("Preset selection"))
        .child(choices(
            k,
            "Preset selection",
            "drop-preset",
            &["Bundled Starters", "File", "Folder"],
            d.preset,
            |s, i| {
                s.drop_draft.preset = i;
                edited(s, true);
            },
        ))
        .children((d.preset != 0).then(|| {
            field(
                k,
                &d.path,
                "Absolute preset path",
                if d.preset == 1 {
                    "/path/to/preset.milk"
                } else {
                    "/path/to/presets"
                },
                "drop-preset-path",
                |s| &mut s.drop_draft.path,
                true,
            )
        }))
        .child(field(
            k,
            &d.deck_b,
            "Deck B (optional)",
            "/path/to/second.milk",
            "drop-deck-b",
            |s| &mut s.drop_draft.deck_b,
            true,
        ))
        .child(caption("Audio reactivity"))
        .child(choices(
            k,
            "Audio reactivity",
            "drop-audio",
            &["Off", "System playback", "Microphone"],
            d.audio,
            |s, i| {
                s.mark_audio_edit(super::AudioEdit::DropMode);
                s.drop_draft.audio = i;
                edited(s, false);
            },
        ))
        .child(caption(
            "Preview uses a test beat, never your audio devices.",
        ))
        .children(d.profile().err().map(|message| caption(&message)))
}

fn field(
    k: &Kit,
    edit: &rune::TextEdit,
    label: &str,
    placeholder: &str,
    key: &'static str,
    bind: fn(&mut Settings) -> &mut rune::TextEdit,
    preview: bool,
) -> El {
    col()
        .min_w(0.)
        .gap(space::S1)
        .child(text(label).wrap().font(k.ty.ui).color(k.c.text_base))
        .child(
            TextInput::new(edit)
                .label(label)
                .placeholder(placeholder)
                .on_edit(bind)
                .on_change(move |s: &mut Settings, _| edited(s, preview))
                .build(k)
                .key(key),
        )
}

fn display_choices(s: &Settings, k: &Kit) -> El {
    let d = &s.drop_draft;
    let mut targets = row().flex_wrap().gap(space::S2);
    for output in std::iter::once(DisplayTarget::All).chain(
        s.outputs
            .iter()
            .filter(|_| crate::displays::legacy_target_choices(s))
            .cloned()
            .map(DisplayTarget::Named),
    ) {
        let label = output.label().to_owned();
        let active = d.output == output;
        targets = targets.child(crate::displays::choice(k, &label, active, move |s| {
            s.drop_draft.output = output.clone();
            edited(s, false);
        }));
    }
    if let DisplayTarget::Named(name) = &d.output
        && !s.outputs.contains(name)
    {
        targets = targets.child(text(format!("{name} disconnected")).wrap().font(k.ty.ui));
    }
    targets.child(crate::displays::per_monitor_choice(s, k))
}

fn choices(
    k: &Kit,
    group: &str,
    key: &str,
    labels: &[&str],
    selected: usize,
    pick: fn(&mut Settings, usize),
) -> El {
    let mut row = row().flex_wrap().gap(space::S1).role("group").label(group);
    for (i, label) in labels.iter().enumerate() {
        row = row.child(
            crate::displays::choice(k, label, selected == i, move |s| pick(s, i))
                .key(format!("{key}-{i}")),
        );
    }
    row
}

pub(super) fn details(s: &Settings, k: &Kit) -> El {
    let d = &s.drop_draft;
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_base);
    col()
        .min_w(0.)
        .gap(space::S2)
        .child(preview_card(s, k, 272.))
        .child(caption("Blend mode (with Deck B)"))
        .child(choices(
            k,
            "Blend mode",
            "drop-blend",
            &[
                "Mix",
                "Add",
                "Screen",
                "Multiply",
                "Difference",
                "Luma-key",
                "Wipe",
            ],
            d.blend,
            |s, i| {
                s.drop_draft.blend = i;
                edited(s, true);
            },
        ))
        .child(field(
            k,
            &d.weight,
            "Blend weight",
            "0 to 1",
            "drop-weight",
            |s| &mut s.drop_draft.weight,
            true,
        ))
        .child(caption("Kaleidoscope"))
        .child(choices(
            k,
            "Kaleidoscope",
            "drop-kaleidoscope",
            &["Off", "2×", "4×", "6×"],
            d.kaleidoscope,
            |s, i| {
                s.drop_draft.kaleidoscope = i;
                edited(s, true);
            },
        ))
        .child(
            row()
                .gap(space::S2)
                .flex_wrap()
                .child(field(
                    k,
                    &d.hue,
                    "Hue (degrees)",
                    "0 to 360",
                    "drop-hue",
                    |s| &mut s.drop_draft.hue,
                    true,
                ))
                .child(field(
                    k,
                    &d.saturation,
                    "Saturation",
                    "0 to 2",
                    "drop-saturation",
                    |s| &mut s.drop_draft.saturation,
                    true,
                ))
                .child(field(
                    k,
                    &d.brightness,
                    "Brightness",
                    "0 to 2",
                    "drop-brightness",
                    |s| &mut s.drop_draft.brightness,
                    true,
                )),
        )
        .child(
            row()
                .gap(space::S2)
                .flex_wrap()
                .child(field(
                    k,
                    &d.duration,
                    "Preset duration (seconds)",
                    "30",
                    "drop-duration",
                    |s| &mut s.drop_draft.duration,
                    true,
                ))
                .child(field(
                    k,
                    &d.beat,
                    "Beat sensitivity",
                    "1",
                    "drop-beat",
                    |s| &mut s.drop_draft.beat,
                    true,
                )),
        )
        .child(fold(
            k,
            "Hardware & Displays",
            s.folds.hardware,
            d.output.label(),
            |s, _| s.folds.hardware = !s.folds.hardware,
            || {
                col()
                    .gap(space::S2)
                    .children(
                        (s.per_monitor || crate::displays::replacing_assignments(s))
                            .then(|| crate::displays::wallpaper_targets(s, k)),
                    )
                    .children((!s.per_monitor).then(|| display_choices(s, k)))
                    .child(field(
                        k,
                        &d.rate,
                        "FPS cap (optional)",
                        "1 to 240",
                        "drop-fps-cap",
                        |s| &mut s.drop_draft.rate,
                        false,
                    ))
            },
        ))
}
