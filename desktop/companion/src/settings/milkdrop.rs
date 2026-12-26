use super::*;
use papertoy_profile_store::{
    DropCycle, DropHardcut, DropMirror, DropNumber, DropPreset, DropSettings,
};

const AUDIO: [AudioMode; 3] = [
    AudioMode::Off,
    AudioMode::SystemPlayback,
    AudioMode::Microphone,
];
const MIRRORS: [DropMirror; 4] = [
    DropMirror::Off,
    DropMirror::Horizontal,
    DropMirror::Vertical,
    DropMirror::Quad,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum PresetMode {
    All,
    Starter,
    Mashup,
    File,
    Folder,
    Milk2,
    Dna,
}
const PRESET_MODES: [PresetMode; 6] = [
    PresetMode::All,
    PresetMode::Starter,
    PresetMode::Mashup,
    PresetMode::File,
    PresetMode::Folder,
    PresetMode::Milk2,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeckBMode {
    Off,
    Starter,
    File,
}
const DECK_B_MODES: [DeckBMode; 3] = [DeckBMode::Off, DeckBMode::Starter, DeckBMode::File];

#[derive(Clone, Copy, PartialEq, Eq)]
enum CycleMode {
    Legacy,
    Seconds,
    Bars,
}
const CYCLE_MODES: [CycleMode; 3] = [CycleMode::Legacy, CycleMode::Seconds, CycleMode::Bars];

pub(crate) struct DropDraft {
    preset: PresetMode,
    path: rune::TextEdit,
    starter: Option<String>,
    mashup_seed: rune::TextEdit,
    mashup_dir: rune::TextEdit,
    dna: [String; 4],
    dna_locks: [bool; 4],
    dna_menu: Option<usize>,
    deck_b_mode: DeckBMode,
    deck_b: rune::TextEdit,
    deck_b_starter: Option<String>,
    starter_moods: [Option<crate::drop::Mood>; 2],
    starter_search: [rune::TextEdit; 2],
    blend: usize,
    kaleidoscope: usize,
    weight: rune::TextEdit,
    hue: rune::TextEdit,
    saturation: rune::TextEdit,
    brightness: rune::TextEdit,
    bloom: rune::TextEdit,
    vignette: rune::TextEdit,
    chromatic: rune::TextEdit,
    mirror: usize,
    duration: rune::TextEdit,
    cycle_mode: CycleMode,
    cycle_seconds: rune::TextEdit,
    cycle_bars: rune::TextEdit,
    beat: rune::TextEdit,
    rate: rune::TextEdit,
    audio: usize,
    audio_app: rune::TextEdit,
    speed: rune::TextEdit,
    hardcut: DropHardcut,
    milk2_override_blend: bool,
    milk2_override_weight: bool,
    beat_clock: crate::audio_editor::BeatClockDraft,
    pub(super) output: DisplayTarget,
    pub(super) touched: bool,
}

impl Default for DropDraft {
    fn default() -> Self {
        Self::with_output(None)
    }
}

impl DropDraft {
    pub(super) fn is_mashup(&self) -> bool {
        self.preset == PresetMode::Mashup
    }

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
        let mut path = String::new();
        let mut starter = None;
        let mut mashup_seed = 0;
        let mut mashup_dir = None;
        let mut dna = <[String; 4]>::default();
        let (mut milk2_override_blend, mut milk2_override_weight) = (false, false);
        let preset = match settings.preset {
            DropPreset::Bundled {} => PresetMode::All,
            DropPreset::BundledPreset { name } => {
                starter = Some(name);
                PresetMode::Starter
            }
            DropPreset::Mashup { seed, dir } => {
                mashup_seed = seed;
                mashup_dir = dir;
                PresetMode::Mashup
            }
            DropPreset::MashupSlots {
                motion,
                overlays,
                warp,
                comp,
            } => {
                dna = [motion, overlays, warp, comp];
                PresetMode::Dna
            }
            DropPreset::File { path: file } => {
                path = file;
                PresetMode::File
            }
            DropPreset::Milk2 {
                path: file,
                override_blend,
                override_weight,
            } => {
                path = file;
                milk2_override_blend = override_blend;
                milk2_override_weight = override_weight;
                PresetMode::Milk2
            }
            DropPreset::Directory { path: dir } => {
                path = dir;
                PresetMode::Folder
            }
        };
        let number = |value: DropNumber| rune::TextEdit::new(value.to_string());
        let (cycle_mode, seconds, bars) = match settings.cycle {
            DropCycle::Legacy => (CycleMode::Legacy, 30, 4),
            DropCycle::Seconds(n) => (CycleMode::Seconds, n, 4),
            DropCycle::Bars(n) => (CycleMode::Bars, 30, n),
        };
        Some(Self {
            preset,
            path: rune::TextEdit::new(path),
            starter,
            mashup_seed: rune::TextEdit::new(mashup_seed.to_string()),
            mashup_dir: rune::TextEdit::new(mashup_dir.unwrap_or_default()),
            dna,
            dna_locks: [false; 4],
            dna_menu: None,
            deck_b_mode: if settings.deck_b_bundled.is_some() {
                DeckBMode::Starter
            } else if settings.deck_b.is_some() {
                DeckBMode::File
            } else {
                DeckBMode::Off
            },
            deck_b: rune::TextEdit::new(settings.deck_b.unwrap_or_default()),
            deck_b_starter: settings.deck_b_bundled,
            starter_moods: [None; 2],
            starter_search: Default::default(),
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
            bloom: number(settings.bloom),
            vignette: number(settings.vignette),
            chromatic: number(settings.chromatic),
            mirror: MIRRORS.iter().position(|&mode| mode == settings.mirror)?,
            duration: number(settings.preset_duration),
            cycle_mode,
            cycle_seconds: rune::TextEdit::new(seconds.to_string()),
            cycle_bars: rune::TextEdit::new(bars.to_string()),
            beat: number(settings.beat_sensitivity),
            rate: rune::TextEdit::new(
                profile
                    .render
                    .fps_cap
                    .map_or_else(String::new, |n| n.to_string()),
            ),
            audio: AUDIO.iter().position(|&v| v == settings.audio)?,
            audio_app: rune::TextEdit::new(settings.audio_app.unwrap_or_default()),
            speed: rune::TextEdit::new(settings.speed.to_string()),
            hardcut: settings.hardcut,
            milk2_override_blend,
            milk2_override_weight,
            beat_clock: settings.beat_clock.into(),
            output: profile.selected_output,
            touched: false,
        })
    }

    pub(super) fn audio(&self) -> AudioMode {
        AUDIO[self.audio]
    }

    pub(super) fn set_audio_intent(&mut self, mode: AudioMode, app: Option<String>) {
        self.audio = AUDIO
            .iter()
            .position(|&value| value == mode)
            .expect("validated MilkDrop audio mode");
        self.audio_app = rune::TextEdit::new(app.unwrap_or_default());
        self.clear_unavailable_hardcut();
    }

    fn seed(&self) -> Option<u64> {
        let text = self.mashup_seed.text.trim();
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
    }

    fn reroll(&mut self) {
        self.mashup_seed =
            rune::TextEdit::new(self.seed().unwrap_or_default().wrapping_add(1).to_string());
    }

    fn playlist(&self) -> bool {
        matches!(self.preset, PresetMode::All | PresetMode::Folder)
    }

    fn hardcut_available(&self) -> bool {
        self.playlist() && (self.audio() != AudioMode::Off || self.beat_clock.enabled)
    }

    fn clear_unavailable_hardcut(&mut self) {
        if !self.hardcut_available() {
            self.hardcut = DropHardcut::Off;
        }
    }

    fn cycle(&self, silent: bool) -> Result<DropCycle, &'static str> {
        if silent || !self.playlist() {
            return Ok(DropCycle::Legacy);
        }
        let interval = |edit: &rune::TextEdit, range: std::ops::RangeInclusive<u32>, error| {
            edit.text
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| range.contains(n))
                .ok_or(error)
        };
        match self.cycle_mode {
            CycleMode::Legacy => Ok(DropCycle::Legacy),
            CycleMode::Seconds => interval(
                &self.cycle_seconds,
                5..=86400,
                "Enter a cycle interval from 5 to 86400 seconds.",
            )
            .map(DropCycle::Seconds),
            CycleMode::Bars => interval(
                &self.cycle_bars,
                1..=64,
                "Enter a cycle interval from 1 to 64 bars.",
            )
            .map(DropCycle::Bars),
        }
    }

    pub(crate) fn engine(&self, silent: bool) -> Result<Engine, String> {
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
                PresetMode::All => DropPreset::Bundled {},
                PresetMode::Starter => DropPreset::BundledPreset {
                    name: self
                        .starter
                        .clone()
                        .ok_or("Pick a starter preset for Deck A.")?,
                },
                PresetMode::Mashup | PresetMode::Dna => self.mashup_preset()?,
                PresetMode::File => DropPreset::File { path: path() },
                PresetMode::Milk2 => DropPreset::Milk2 {
                    path: path(),
                    override_blend: self.milk2_override_blend,
                    override_weight: self.milk2_override_weight,
                },
                PresetMode::Folder => DropPreset::Directory { path: path() },
            },
            deck_b: (self.deck_b_mode == DeckBMode::File).then(|| self.deck_b.text.clone()),
            deck_b_bundled: if self.deck_b_mode == DeckBMode::Starter {
                Some(
                    self.deck_b_starter
                        .clone()
                        .ok_or("Pick a starter preset for Deck B.")?,
                )
            } else {
                None
            },
            blend_mode: crate::drop::BLENDS[self.blend],
            blend_weight: number(&self.weight, "blend weight")?,
            kaleidoscope: crate::drop::KALEIDOSCOPES[self.kaleidoscope],
            hue_shift: number(&self.hue, "hue")?,
            saturation: number(&self.saturation, "saturation")?,
            brightness: number(&self.brightness, "brightness")?,
            bloom: number(&self.bloom, "bloom")?,
            vignette: number(&self.vignette, "vignette")?,
            chromatic: number(&self.chromatic, "chromatic")?,
            mirror: MIRRORS[self.mirror],
            preset_duration: number(&self.duration, "preset duration")?,
            cycle: self.cycle(silent)?,
            beat_sensitivity: number(&self.beat, "beat sensitivity")?,
            audio: if silent { AudioMode::Off } else { self.audio() },
            audio_app: if silent {
                None
            } else {
                crate::audio_app::name(self.audio(), &self.audio_app)
            },
            hardcut: if silent {
                DropHardcut::Off
            } else {
                self.hardcut
            },
            speed: self
                .speed
                .text
                .trim()
                .parse()
                .map_err(|_| "Enter a speed from 0.25 to 3.")?,
            beat_clock: if silent {
                Default::default()
            } else {
                self.beat_clock.settings()?
            },
        };
        settings.validate()?;
        Ok(Engine::Drop { settings })
    }

    fn mashup_preset(&self) -> Result<DropPreset, &'static str> {
        match self.preset {
            PresetMode::Mashup => Ok(DropPreset::Mashup {
                seed: self
                    .seed()
                    .ok_or("Enter a whole mashup seed from 0 to 18446744073709551615.")?,
                dir: (!self.mashup_dir.text.is_empty()).then(|| self.mashup_dir.text.clone()),
            }),
            PresetMode::Dna if self.dna.iter().all(|name| !name.is_empty()) => {
                let [motion, overlays, warp, comp] = self.dna.clone();
                Ok(DropPreset::MashupSlots {
                    motion,
                    overlays,
                    warp,
                    comp,
                })
            }
            _ => Err("Choose a bundled preset for each Mashup DNA slot."),
        }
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

pub(super) fn load_dropped(s: &mut Settings, path: PathBuf, milk2: bool) {
    s.drop_draft.path = rune::TextEdit::new(path.to_string_lossy());
    s.drop_draft.preset = if milk2 {
        PresetMode::Milk2
    } else {
        PresetMode::File
    };
    s.drop_draft.milk2_override_blend = false;
    s.drop_draft.milk2_override_weight = false;
    s.drop_draft.clear_unavailable_hardcut();
    edited(s, true);
}

pub(super) fn library(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    let d = &s.drop_draft;
    col()
        .min_w(0.)
        .gap(space::S2)
        .child(library_source(s, k))
        .child(native_sources(s, k))
        .child(scenes_bar(s, k))
        .child(deck_a_card(s, k, layer))
        .children((d.preset != PresetMode::Milk2).then(|| deck_b_card(s, k)))
        .child(
            section_card(k, "Audio reactivity")
                .child(choices(
                    k,
                    "Audio reactivity",
                    "drop-audio",
                    &["Off", "System playback", "Microphone"],
                    d.audio,
                    |s, i| {
                        s.mark_audio_edit(super::AudioEdit::DropMode);
                        s.drop_draft.audio = i;
                        if AUDIO[i] != AudioMode::SystemPlayback {
                            s.drop_draft.audio_app = Default::default();
                        }
                        s.drop_draft.clear_unavailable_hardcut();
                        edited(s, false);
                    },
                ))
                .children((d.audio() == AudioMode::SystemPlayback).then(|| {
                    crate::audio_app::picker(
                        s,
                        k,
                        "drop-audio-app",
                        &d.audio_app,
                        |s| &mut s.drop_draft.audio_app,
                        |s| {
                            s.mark_audio_edit(super::AudioEdit::DropMode);
                            edited(s, false);
                        },
                    )
                }))
                .child(caption(
                    k,
                    "Preview uses a test beat, never your audio devices.",
                ))
                .child(crate::audio_editor::beat_clock_row(
                    k,
                    &d.beat_clock,
                    "drop",
                    |s| {
                        s.drop_draft.beat_clock.enabled = !s.drop_draft.beat_clock.enabled;
                        if !s.drop_draft.beat_clock.enabled
                            && s.drop_draft.cycle_mode == CycleMode::Bars
                        {
                            s.drop_draft.cycle_mode = CycleMode::Legacy;
                        }
                        s.drop_draft.clear_unavailable_hardcut();
                        edited(s, false);
                    },
                    |s| &mut s.drop_draft.beat_clock.port,
                    |s, _| edited(s, false),
                )),
        )
        .child(live_actions(s, k))
        .children(d.profile().err().map(|message| caption(k, &message)))
}

fn deck_a_card(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    let d = &s.drop_draft;
    let selection = choices(
        k,
        "Preset selection",
        "drop-preset",
        &[
            "All Starters",
            "Pick Starter",
            "DNA Mashup",
            "File",
            "Folder",
            "Double preset (.milk2)",
        ],
        PRESET_MODES
            .iter()
            .position(|mode| {
                *mode == d.preset || (*mode == PresetMode::Mashup && d.preset == PresetMode::Dna)
            })
            .unwrap(),
        |s, i| {
            let d = &mut s.drop_draft;
            let next = PRESET_MODES[i];
            if d.preset == PresetMode::Dna && next == PresetMode::Mashup {
                return;
            }
            if (d.preset == PresetMode::Milk2) != (next == PresetMode::Milk2) {
                d.path = Default::default();
            }
            d.preset = next;
            d.dna_menu = None;
            if next == PresetMode::Milk2 {
                d.deck_b_mode = DeckBMode::Off;
                d.milk2_override_blend = false;
                d.milk2_override_weight = false;
            }
            d.clear_unavailable_hardcut();
            if !s.drop_draft.playlist() {
                s.drop_draft.cycle_mode = CycleMode::Legacy;
            }
            edited(s, true);
        },
    );
    let controls = match d.preset {
        PresetMode::All => None,
        PresetMode::Starter => Some(starters(s, k, false)),
        PresetMode::Mashup => Some(mashup_controls(s, k)),
        PresetMode::Dna => Some(dna_controls(s, k, layer)),
        PresetMode::Milk2 => Some(milk2_file(s, k)),
        PresetMode::File | PresetMode::Folder => Some(field(
            k,
            &d.path,
            "Absolute preset path",
            if d.preset == PresetMode::File {
                "/path/to/preset.milk"
            } else {
                "/path/to/presets"
            },
            "drop-preset-path",
            |s| &mut s.drop_draft.path,
            true,
        )),
    };
    section_card(k, "Deck A")
        .child(selection)
        .children(d.playlist().then(|| cycle_controls(d, k)))
        .children(controls)
        .children(
            (d.preset == PresetMode::Milk2 || d.deck_b_mode != DeckBMode::Off).then(|| {
                col()
                    .gap(space::S1)
                    .child(
                        Button::new("Export .milk2")
                            .help("Save both decks to the profile’s double-presets folder")
                            .disabled(s.milk2_export_pending || d.engine(true).is_err())
                            .on_press(export_milk2)
                            .build(k)
                            .key("drop-export-milk2")
                            .press_on_return(),
                    )
                    .child(caption(k, &s.milk2_export_notice).live_region(LiveRegion::Polite))
            }),
        )
}

fn dna_names(starters: Option<&[crate::drop::Starter]>) -> impl Iterator<Item = &str> + Clone {
    starters
        .unwrap_or_default()
        .iter()
        .map(|entry| entry.name.as_str())
        .filter(|name| !name.contains(','))
}

fn roll_dna(d: &mut DropDraft, names: &[&str], seed: u64) {
    for (i, slot) in d.dna.iter_mut().enumerate() {
        if d.dna_locks[i] {
            continue;
        }
        let hash = blake3::hash(&[seed.to_le_bytes(), (i as u64).to_le_bytes()].concat());
        let roll = u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap());
        let count = names.iter().filter(|name| **name != slot).count();
        if count != 0 {
            *slot = names
                .iter()
                .copied()
                .filter(|name| *name != slot)
                .nth((roll % count as u64) as usize)
                .unwrap()
                .into();
        }
    }
}

fn dna_controls(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    use rune_kit::{Select, SelectAppearance};
    let d = &s.drop_draft;
    let names: Vec<_> = dna_names(s.drop_starters.as_deref()).collect();
    let mut panel = section_card(k, "Mashup DNA Mixer").child(caption(
        k,
        "Choose four bundled presets. Lock the parts you want to keep before rolling.",
    ));
    for (i, label) in ["Motion", "Overlays", "Warp", "Comp"]
        .into_iter()
        .enumerate()
    {
        panel = panel.child(
            row()
                .gap(space::S2)
                .child(
                    Select::new(&format!("drop-dna-{i}"), &names)
                        .label(label)
                        .placeholder(label)
                        .current(
                            Some(&d.dna[i])
                                .filter(|name| !name.is_empty())
                                .map(String::as_str),
                        )
                        .appearance(SelectAppearance::Field)
                        .fill()
                        .disabled(names.is_empty())
                        .open(d.dna_menu == Some(i))
                        .on_toggle(move |s: &mut Settings| {
                            s.drop_draft.dna_menu = (s.drop_draft.dna_menu != Some(i)).then_some(i)
                        })
                        .on_close(|s: &mut Settings| s.drop_draft.dna_menu = None)
                        .on_choose(move |s: &mut Settings, name, _| {
                            s.drop_draft.dna[i] = name.into();
                            s.drop_draft.dna_menu = None;
                            edited(s, true);
                        })
                        .build(k, layer),
                )
                .child(
                    crate::displays::choice(
                        k,
                        &format!("Lock {label}"),
                        d.dna_locks[i],
                        move |s: &mut Settings| {
                            s.drop_draft.dna_locks[i] = !s.drop_draft.dna_locks[i];
                        },
                    )
                    .key(format!("drop-dna-lock-{i}")),
                ),
        );
    }
    panel
        .child(
            row()
                .gap(space::S2)
                .flex_wrap()
                .child(
                    Button::new("Roll Unlocked")
                        .disabled(names.is_empty() || d.dna_locks.iter().all(|&lock| lock))
                        .on_press(|s: &mut Settings| {
                            let names: Vec<_> = dna_names(s.drop_starters.as_deref()).collect();
                            roll_dna(&mut s.drop_draft, &names, super::control::seed(None));
                            edited(s, true);
                        })
                        .build(k)
                        .key("drop-dna-roll")
                        .press_on_return(),
                )
                .child(
                    Button::new("Export .milk")
                        .disabled(d.mashup_preset().is_err() || s.mashup_export_pending)
                        .on_press(export_mashup)
                        .build(k)
                        .key("drop-export-mashup")
                        .press_on_return(),
                ),
        )
        .children(
            (!s.mashup_export_notice.is_empty())
                .then(|| caption(k, &s.mashup_export_notice).live_region(LiveRegion::Polite)),
        )
        .child(
            Button::new("Use a Mashup Seed")
                .on_press(|s: &mut Settings| {
                    s.drop_draft.preset = PresetMode::Mashup;
                    s.drop_draft.dna_menu = None;
                    edited(s, true);
                })
                .build(k)
                .key("drop-dna-use-seed")
                .press_on_return(),
        )
}

fn milk2_file(s: &Settings, k: &Kit) -> El {
    col()
        .gap(space::S1)
        .child(caption(
            k,
            "The file supplies both decks and their blend. Override the blend below if needed.",
        ))
        .child(field(
            k,
            &s.drop_draft.path,
            "Absolute .milk2 path",
            "/path/to/pair.milk2",
            "drop-preset-path",
            |s| &mut s.drop_draft.path,
            true,
        ))
        .child(
            Button::new("Choose .milk2 file")
                .on_press_tx(|s: &mut Settings, tx: &mut Tx| {
                    let output = s.drop_draft.output.clone();
                    tx.open_file(
                        rune::FileDialogOptions {
                            title: "Choose a MilkDrop double preset".into(),
                            ..Default::default()
                        }
                        .filter("MilkDrop double presets", &["milk2", "MILK2"]),
                        move |s: &mut Settings, result, _| {
                            if s.workspace != Workspace::Drop
                                || s.drop_draft.preset != PresetMode::Milk2
                                || s.drop_draft.output != output
                            {
                                return;
                            }
                            match result {
                                Ok(Some(path)) => match path.to_str() {
                                    Some(path) => {
                                        s.drop_draft.path = rune::TextEdit::new(path);
                                        edited(s, true);
                                    }
                                    None => s.status("Preset path must be UTF-8.".into()),
                                },
                                Ok(None) => (),
                                Err(e) => s.status(format!("Could not choose a preset: {e}")),
                            }
                        },
                    );
                })
                .build(k)
                .key("drop-choose-milk2")
                .press_on_return(),
        )
}

fn export_milk2(s: &mut Settings) {
    if s.milk2_export_pending {
        return;
    }
    let (Some(bin), Some(worker), Ok(Engine::Drop { settings })) = (
        s.drop_renderer.clone(),
        &s.validator,
        s.drop_draft.engine(true),
    ) else {
        return;
    };
    let request = crate::drop::Milk2Export {
        bin,
        settings,
        profile: s.profile_dir.clone(),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    s.milk2_export_pending = worker.try_send(Request::ExportMilk2(request)).is_ok();
    s.milk2_export_notice = if s.milk2_export_pending {
        "Exporting .milk2…"
    } else {
        "Export worker is busy. Try again shortly."
    }
    .into();
}

fn live_actions(s: &Settings, k: &Kit) -> El {
    use crate::drop::LiveAction;
    let target = s.active_monitor();
    let saved = s.saved_wallpaper.as_ref();
    let running_drop = match target {
        Some(key) => {
            s.running_outputs.iter().any(|name| name == key)
                && s.monitor_profile(key)
                    .is_some_and(|p| matches!(p.engine, Engine::Drop { .. }))
        }
        None => {
            s.playback == Playback::Running
                && saved
                    .and_then(|w| w.single())
                    .is_some_and(|p| matches!(p.engine, Engine::Drop { .. }))
        }
    };
    let disabled =
        !running_drop || s.quiet.blocks_playback() || s.pending() || s.microphone_prompt.is_some();
    let mut buttons = row().gap(space::S1).flex_wrap();
    for (i, label) in ["Randomize Color", "Undo Color", "Remash", "Undo Preset"]
        .into_iter()
        .enumerate()
    {
        buttons = buttons.child(
            Button::new(label)
                .disabled(disabled)
                .on_press(move |s: &mut Settings| {
                    if s.microphone_prompt.is_some() {
                        return;
                    }
                    let seed = || {
                        use std::hash::{BuildHasher, RandomState};
                        RandomState::new().hash_one(Instant::now())
                    };
                    let action = match i {
                        0 => LiveAction::RandomizeColor(seed()),
                        1 => LiveAction::UndoColor,
                        2 => LiveAction::Remash(seed()),
                        _ => LiveAction::UndoPreset,
                    };
                    let previous = s.generation;
                    s.send(Action::DropLive(
                        s.active_monitor().map(str::to_owned),
                        action,
                    ));
                    if s.generation != previous {
                        s.drop_live_job = Some(s.generation);
                        s.drop_live_notice = "Waiting for PaperDrop…".into();
                    }
                })
                .build(k)
                .key(format!("drop-live-{i}"))
                .press_on_return(),
        );
    }
    section_card(k, "Running wallpaper")
        .child(caption(k, "These controls change live playback only. Apply or restart to return to saved settings. Scenes are unchanged."))
        .child(buttons)
        .child(caption(k, &s.drop_live_notice).live_region(LiveRegion::Polite))
}

fn cycle_controls(d: &DropDraft, k: &Kit) -> El {
    col()
        .gap(space::S1)
        .child(caption(k, "Wallpaper cycling"))
        .child(choices(
            k,
            "Deck A cycling",
            "drop-cycle",
            &["Preset duration", "Every N seconds", "Every N bars"],
            CYCLE_MODES
                .iter()
                .position(|&mode| mode == d.cycle_mode)
                .unwrap(),
            |s, i| {
                s.drop_draft.cycle_mode = CYCLE_MODES[i];
                if s.drop_draft.cycle_mode == CycleMode::Bars {
                    s.drop_draft.beat_clock.enabled = true;
                }
                edited(s, false);
            },
        ))
        .children(match d.cycle_mode {
            CycleMode::Legacy => None,
            CycleMode::Seconds => Some(
                field(
                    k,
                    &d.cycle_seconds,
                    "Cycle seconds (5–86400)",
                    "30",
                    "drop-cycle-seconds",
                    |s| &mut s.drop_draft.cycle_seconds,
                    false,
                )
                .w(180.),
            ),
            CycleMode::Bars => Some(
                col()
                    .gap(space::S1)
                    .child(caption(
                        k,
                        "Cycles only while the beat clock is locked and playing.",
                    ))
                    .child(
                        field(
                            k,
                            &d.cycle_bars,
                            "Cycle bars (1–64)",
                            "4",
                            "drop-cycle-bars",
                            |s| &mut s.drop_draft.cycle_bars,
                            false,
                        )
                        .w(180.),
                    ),
            ),
        })
}

fn mashup_controls(s: &Settings, k: &Kit) -> El {
    let d = &s.drop_draft;
    col()
        .gap(space::S2)
        .child(caption(
            k,
            "Splice four presets into one. Blank folder uses the bundled starters.",
        ))
        .child(field(
            k,
            &d.mashup_seed,
            "Mashup Seed",
            "0",
            "drop-mashup-seed",
            |s| &mut s.drop_draft.mashup_seed,
            true,
        ))
        .child(
            row()
                .gap(space::S2)
                .flex_wrap()
                .child(
                    Button::new("New Mashup")
                        .variant(ButtonVariant::Contrast)
                        .on_press(new_mashup)
                        .build(k)
                        .key("drop-new-mashup")
                        .press_on_return(),
                )
                .child(
                    Button::new("Export .milk")
                        .help("Save this preset in the profile's mashups folder")
                        .disabled(d.seed().is_none() || s.mashup_export_pending)
                        .on_press(export_mashup)
                        .build(k)
                        .key("drop-export-mashup")
                        .press_on_return(),
                ),
        )
        .children(
            (!s.mashup_export_notice.is_empty())
                .then(|| caption(k, &s.mashup_export_notice).live_region(LiveRegion::Polite)),
        )
        .child(field(
            k,
            &d.mashup_dir,
            "Custom folder (optional)",
            "/path/to/presets",
            "drop-mashup-dir",
            |s| &mut s.drop_draft.mashup_dir,
            true,
        ))
        .child(
            Button::new("Mashup DNA Mixer")
                .on_press(|s: &mut Settings| {
                    let names = dna_names(s.drop_starters.as_deref());
                    for (slot, name) in s.drop_draft.dna.iter_mut().zip(names.cycle()) {
                        if slot.is_empty() {
                            *slot = name.into();
                        }
                    }
                    s.drop_draft.preset = PresetMode::Dna;
                    edited(s, true);
                })
                .build(k)
                .key("drop-dna-open")
                .press_on_return(),
        )
}

fn export_mashup(s: &mut Settings) {
    let (Some(bin), Ok(preset), Some(worker)) = (
        s.drop_renderer.clone(),
        s.drop_draft.mashup_preset(),
        &s.validator,
    ) else {
        return;
    };
    if s.mashup_export_pending {
        return;
    }
    let request = crate::drop::MashupExport {
        bin,
        preset,
        profile: s.profile_dir.clone(),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    s.mashup_export_pending = worker.try_send(Request::ExportMashup(request)).is_ok();
    s.mashup_export_notice = if s.mashup_export_pending {
        "Exporting mashup…"
    } else {
        "Export worker is busy. Try again shortly."
    }
    .into();
}

fn deck_b_card(s: &Settings, k: &Kit) -> El {
    let d = &s.drop_draft;
    let selection = choices(
        k,
        "Deck B",
        "drop-deck-b-mode",
        &["Off", "Starter", "File"],
        DECK_B_MODES
            .iter()
            .position(|mode| *mode == d.deck_b_mode)
            .unwrap(),
        |s, i| {
            s.drop_draft.deck_b_mode = DECK_B_MODES[i];
            edited(s, true);
        },
    );
    let controls = match d.deck_b_mode {
        DeckBMode::Off => None,
        DeckBMode::Starter => Some(starters(s, k, true)),
        DeckBMode::File => Some(field(
            k,
            &d.deck_b,
            "Absolute Deck B path",
            "/path/to/second.milk",
            "drop-deck-b",
            |s| &mut s.drop_draft.deck_b,
            true,
        )),
    };
    section_card(k, "Deck B")
        .child(selection)
        .children(controls)
}

pub(super) fn new_mashup(s: &mut Settings) {
    s.drop_draft.reroll();
    edited(s, true);
}

fn starter_label(name: &str) -> String {
    let stem = name.strip_suffix(".milk").unwrap_or(name);
    let stem = stem
        .split_once('-')
        .filter(|(prefix, _)| !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit()))
        .map_or(stem, |(_, rest)| rest);
    let label = stem
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            let mut word: String = chars.next().unwrap().to_uppercase().collect();
            word.push_str(chars.as_str());
            word
        })
        .collect::<Vec<_>>()
        .join(" ");
    if label.is_empty() {
        name.to_owned()
    } else {
        label
    }
}

fn starter_matches(entry: &crate::drop::Starter, query: &Search) -> bool {
    let mood = crate::drop::Mood::CHOICES
        .iter()
        .find(|(_, mood)| Some(*mood) == entry.mood)
        .map(|(label, _)| *label)
        .unwrap_or_default();
    query.matches([entry.name.as_str(), &starter_label(&entry.name), mood])
}

#[test]
fn bundled_preset_queries_combine_name_and_mood() {
    let entry: crate::drop::Starter =
        serde_json::from_str(r#"{"index":0,"name":"01-everforest-pulse.milk","mood":"organic"}"#)
            .unwrap();
    assert!(starter_matches(&entry, &Search::new("  PULSE organic ")));
    assert!(!starter_matches(&entry, &Search::new("pulse cyber")));
    assert!(starter_matches(&entry, &Search::new("")));
}

fn starters(s: &Settings, k: &Kit, deck_b: bool) -> El {
    let deck = usize::from(deck_b);
    let selected_mood = s.drop_draft.starter_moods[deck];
    let active = if deck_b {
        &s.drop_draft.deck_b_starter
    } else {
        &s.drop_draft.starter
    };
    let prefix = if deck_b {
        "drop-starter-b"
    } else {
        "drop-starter-a"
    };
    let has_moods = s
        .drop_starters
        .as_ref()
        .is_some_and(|entries| entries.iter().any(|entry| entry.mood.is_some()));
    let query = Search::new(&s.drop_draft.starter_search[deck].text);
    let visible = |entry: &&crate::drop::Starter| {
        (!has_moods || selected_mood.is_none() || entry.mood == selected_mood)
            && starter_matches(entry, &query)
    };
    let mut pane = col().gap(space::S1).min_w(0.);
    let mut list = row()
        .flex_wrap()
        .min_w(0.)
        .gap(space::S1)
        .role("group")
        .label(if deck_b {
            "Deck B starters"
        } else {
            "Deck A starters"
        });
    match s.drop_starters.as_deref() {
        None => list = list.child(caption(k, "Looking for bundled starters…")),
        Some([]) => {
            list = list.child(caption(
                k,
                "No starter list available. All Starters and local presets are still available.",
            ))
        }
        Some(entries) => {
            pane = pane.child(
                TextInput::new(&s.drop_draft.starter_search[deck])
                    .label(if deck_b {
                        "Search Deck B presets"
                    } else {
                        "Search Deck A presets"
                    })
                    .placeholder("Search preset name or mood")
                    .on_edit(move |s: &mut Settings| &mut s.drop_draft.starter_search[deck])
                    .build(k)
                    .key(format!("{prefix}-search")),
            );
            if has_moods {
                let mut filters = row()
                    .flex_wrap()
                    .gap(space::S1)
                    .role("group")
                    .label("Starter mood");
                for (label, mood) in std::iter::once(("All moods", None))
                    .chain(crate::drop::Mood::CHOICES.map(|(label, mood)| (label, Some(mood))))
                {
                    filters = filters.child(
                        crate::displays::choice(k, label, selected_mood == mood, move |s| {
                            s.drop_draft.starter_moods[deck] = mood
                        })
                        .key(format!("{prefix}-mood-{label}")),
                    );
                }
                pane = pane.child(filters);
            }
            let mut shown = entries.iter().filter(visible).peekable();
            if shown.peek().is_none() {
                list = list.child(caption(k, "No matching presets."));
            }
            for entry in shown {
                let name = &entry.name;
                let key = format!("{prefix}-{name}");
                let selected = active.as_ref() == Some(name);
                let name = name.clone();
                list = list.child(
                    crate::displays::choice(k, &starter_label(&name), selected, move |s| {
                        if deck_b {
                            s.drop_draft.deck_b_starter = Some(name.clone());
                        } else {
                            s.drop_draft.starter = Some(name.clone());
                        }
                        edited(s, true);
                    })
                    .key(key),
                );
            }
        }
    }
    if let Some(name) = active
        && !s.drop_starters.as_ref().is_some_and(|entries| {
            entries
                .iter()
                .filter(visible)
                .any(|entry| entry.name == *name)
        })
    {
        list = list.child(caption(k, &format!("Selected: {}", starter_label(name))));
    }
    pane.child(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milk2_scene_and_draft_round_trip_without_opening_capture_in_preview() {
        let root = tempfile::tempdir().unwrap();
        let mut p = crate::drop::fixture();
        let Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.preset = DropPreset::Milk2 {
            path: "/offline disk/a pair.milk2".into(),
            override_blend: false,
            override_weight: true,
        };
        settings.speed = 2.25;
        settings.audio = AudioMode::SystemPlayback;
        settings.audio_app = Some("Music Player".into());
        let profile = root.path().join("profile");
        let mut scenes = crate::scenes::Scenes::load(&profile);
        let wall: WallpaperProfile = p.clone().into();
        scenes
            .insert("Double preset", wall.clone(), |text| {
                crate::scenes::Scenes::save(&profile, &text)
            })
            .unwrap();
        assert!(
            crate::scenes::Scenes::load(&profile)
                .entries()
                .any(|(_, scene)| scene.wallpaper == wall)
        );
        let d = DropDraft::from_profile(p.clone()).unwrap();
        assert_eq!(d.profile().unwrap(), p);
        let silent = d.engine(true).unwrap();
        assert_eq!(silent.audio_mode(), AudioMode::Off);
        assert_eq!(silent.audio_app(), None);
        assert!(
            crate::drop::style(&silent)
                .unwrap()
                .windows(2)
                .any(|pair| pair == ["--speed", "2.25"])
        );
    }

    #[test]
    fn cycle_draft_round_trips_and_keeps_previews_silent() {
        for cycle in [DropCycle::Seconds(15), DropCycle::Bars(4)] {
            let mut profile = crate::drop::fixture();
            let Engine::Drop { settings } = &mut profile.engine else {
                unreachable!()
            };
            settings.cycle = cycle;
            settings.beat_clock.enabled = matches!(cycle, DropCycle::Bars(_));
            let mut draft = DropDraft::from_profile(profile.clone()).unwrap();
            assert_eq!(draft.profile().unwrap(), profile);
            let Engine::Drop { settings } = draft.engine(true).unwrap() else {
                unreachable!()
            };
            assert!(settings.cycle.is_legacy() && settings.beat_clock.is_default());
            draft.preset = PresetMode::Starter;
            draft.starter = Some("01-everforest-pulse.milk".into());
            let Engine::Drop { settings } = draft.profile().unwrap().engine else {
                unreachable!()
            };
            assert!(settings.cycle.is_legacy());
        }
    }

    #[test]
    fn drop_drafts_restore_every_blend_and_mirror_with_bloom() {
        for blend in crate::drop::BLENDS {
            for mirror in MIRRORS {
                let mut profile = crate::drop::fixture();
                let Engine::Drop { settings } = &mut profile.engine else {
                    unreachable!()
                };
                settings.blend_mode = blend;
                settings.mirror = mirror;
                settings.bloom = 0.62.try_into().unwrap();
                let draft = DropDraft::from_profile(profile.clone()).unwrap();
                assert_eq!(draft.profile().unwrap(), profile);
                let args = crate::drop::style(&draft.engine(true).unwrap()).unwrap();
                assert!(
                    args.windows(2)
                        .any(|pair| pair == ["--blend-mode", crate::drop::blend_name(blend)])
                );
                assert!(args.windows(2).any(|pair| pair == ["--bloom", "0.62"]));
                assert_eq!(
                    args.windows(2)
                        .any(|pair| pair == ["--mirror", mirror.as_str()]),
                    !mirror.is_off()
                );
            }
        }
    }
    use std::{
        fs,
        path::Path,
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn next_preview(jobs: &mpsc::Receiver<Request>) -> Arc<StillPreview> {
        let Request::Preview(request) = jobs.try_recv().unwrap() else {
            panic!("expected a MilkDrop still request")
        };
        request
    }

    fn render_preview(root: &Path, request: &StillPreview, sources: &[&str]) -> Vec<u8> {
        let pixels = validator::preview_drop(request).unwrap();
        let recorded = fs::read_to_string(root.join("drop-preview-args")).unwrap();
        let mut actual: Vec<_> = recorded.lines().collect();
        let output = actual
            .iter()
            .position(|&arg| arg == "--export-still-png")
            .unwrap()
            + 1;
        assert!(
            !Path::new(actual[output]).exists(),
            "still export left a PNG"
        );
        actual[output] = "<temporary PNG>";
        let expected: Vec<_> = sources
            .iter()
            .copied()
            .chain([
                "--blend-mode",
                "mix",
                "--blend-weight",
                "0.5",
                "--kaleidoscope",
                "1",
                "--hue-shift",
                "0",
                "--saturation",
                "1",
                "--brightness",
                "1",
                "--preset-duration",
                "30",
                "--beat-sensitivity",
                "1",
                "--export-still-png",
                "<temporary PNG>",
                "--width",
                "384",
                "--height",
                "216",
                "--frames",
                "20",
                "--test-beat",
            ])
            .collect();
        assert_eq!(actual, expected);
        pixels
    }

    fn finish_stale(ui: &mut Settings, request: Arc<StillPreview>) {
        assert!(request.cancelled());
        ui.preview_finished(request, Ok(vec![42; 384 * 216 * 4]));
        assert!(
            ui.preview_image.is_none(),
            "a stale preview repainted the active draft"
        );
    }

    fn select_mashup(ui: &mut Settings, seed: u64) {
        ui.drop_draft.preset = PresetMode::Mashup;
        ui.drop_draft.mashup_seed = rune::TextEdit::new(seed.to_string());
        edited(ui, true);
    }

    #[test]
    fn milkdrop_monitor_drafts_isolate_pending_previews_and_confirm_independent_assignments() {
        use papertoy_profile_store::{self as store, WallpaperProfile};
        const A: &str = "DP-1";
        const B: &str = "DP-2";
        const A_STARTER: &str = "10-aurora-warp.milk";
        const B_STARTER: &str = "01-everforest-pulse.milk";
        const A_DECK_B: &str = "07-kaleido-lotus.milk";
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config = root.join("profiles");
        let file = root.join("Deck B.milk");
        fs::write(&file, "fixture").unwrap();
        let file = file.to_str().unwrap();
        let a_starter = ["--bundled-preset", A_STARTER, "--deck-b-bundled", A_DECK_B];
        let b_starter = ["--bundled-preset", B_STARTER, "--deck-b", file];
        let a_mash = ["--mashup-seed", "44", "--deck-b-bundled", A_DECK_B];
        let b_mash = ["--mashup-seed", "901", "--deck-b", file];
        let mut png = png::Encoder::new(
            fs::File::create(root.join("preview.png")).unwrap(),
            384,
            216,
        );
        png.set_color(png::ColorType::Rgba);
        png.write_header()
            .unwrap()
            .write_image_data(&vec![255; 384 * 216 * 4])
            .unwrap();
        let drop_bin = crate::drop::mock_binary(root);

        std::thread::scope(|scope| {
            let (worker, jobs) = mpsc::sync_channel(1);
            let (report, reports) = mpsc::channel();
            let (validator, previews) = mpsc::sync_channel(1);
            let ui = Settings {
                drop_renderer: Some(drop_bin.clone()),
                validator: Some(validator),
                worker: Some(worker),
                generation: 1,
                window_open: true,
                outputs: vec![A.into(), B.into()],
                ..Default::default()
            };
            let mut controller = Controller::new(
                root.join("unused-papertoy"),
                root.into(),
                config.clone(),
                ui.stop.clone(),
            );
            controller.topology.publish([A.into(), B.into()]);
            controller.drop_renderer = Some(drop_bin);
            let controller = scope.spawn(move || {
                controller.run(jobs, |r| {
                    let _ = report.send(r);
                })
            });
            let mut rt = rune::Runtime::new(ui, view, (900., 700.), rune::Env::new(true, 1.));
            let apply = |rt: &mut rune::Runtime<Settings>, selected: &str, revision| {
                let expected = rt.state.drop_draft.profile().unwrap();
                assert_eq!(
                    expected.selected_output,
                    DisplayTarget::Named(selected.into())
                );
                rt.update(|s, tx| s.apply(tx));
                let id = rt.state.generation;
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let r = reports
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .unwrap();
                    let confirmed = r.confirmed_apply == Some(id);
                    rt.state.report(r);
                    if confirmed {
                        break;
                    }
                }
                let saved = store::load(&config).unwrap().unwrap();
                assert!(saved.is_v3());
                assert_eq!(saved.revision, revision);
                let WallpaperProfile::Independent { assignments, .. } = saved.profile else {
                    panic!("expected independent assignments")
                };
                assert_eq!(assignments[selected].launch(selected), expected);
                assignments
            };
            let complete = |ui: &mut Settings, flags: &[&str]| {
                let r = next_preview(&previews);
                let pixels = render_preview(root, &r, flags);
                ui.preview_finished(r, Ok(pixels));
                assert!(ui.preview_image.is_some());
            };

            let ui = &mut rt.state;
            ui.edit_monitor(A.into());
            ui.switch_workspace(Workspace::Drop);
            let unedited = next_preview(&previews);
            ui.drop_draft.preset = PresetMode::Starter;
            ui.drop_draft.starter = Some(A_STARTER.into());
            ui.drop_draft.deck_b_mode = DeckBMode::Starter;
            ui.drop_draft.deck_b_starter = Some(A_DECK_B.into());
            edited(ui, true);
            finish_stale(ui, unedited);
            let pending_a = next_preview(&previews);
            render_preview(root, &pending_a, &a_starter);

            ui.edit_monitor(B.into());
            assert!(ui.workspace == Workspace::Local);
            ui.switch_workspace(Workspace::Drop);
            ui.drop_draft.preset = PresetMode::Starter;
            ui.drop_draft.starter = Some(B_STARTER.into());
            ui.drop_draft.deck_b_mode = DeckBMode::File;
            ui.drop_draft.deck_b = rune::TextEdit::new(file.to_owned());
            edited(ui, true);
            finish_stale(ui, pending_a);
            let pending_b = next_preview(&previews);
            render_preview(root, &pending_b, &b_starter);
            ui.switch_workspace(Workspace::Local);
            finish_stale(ui, pending_b);
            assert!(previews.try_recv().is_err());
            ui.switch_workspace(Workspace::Drop);
            complete(ui, &b_starter);

            select_mashup(ui, 901);
            let pending = next_preview(&previews);
            for page in [Page::AppSettings, Page::Experimental] {
                ui.switch_page(page);
                assert!(previews.try_recv().is_err());
            }
            ui.switch_page(Page::Wallpaper);
            finish_stale(ui, pending);
            assert_eq!(ui.drop_draft.seed(), Some(901));
            assert_eq!(ui.drop_draft.starter.as_deref(), Some(B_STARTER));
            complete(ui, &b_mash);
            assert!(
                !config.join("launcher.toml").exists(),
                "draft edits saved before Apply"
            );
            let first = apply(&mut rt, B, 1);
            assert_eq!(first.len(), 1);

            rt.state.edit_monitor(A.into());
            assert!(rt.state.workspace == Workspace::Drop);
            complete(&mut rt.state, &a_starter);
            let second = apply(&mut rt, A, 2);
            assert_eq!(second.len(), 2);
            assert_eq!(second[B], first[B]);

            let ui = &mut rt.state;
            select_mashup(ui, 44);
            let pending = next_preview(&previews);
            ui.edit_monitor(B.into());
            assert_eq!(ui.drop_draft.seed(), Some(901));
            finish_stale(ui, pending);
            complete(ui, &b_mash);
            ui.edit_monitor(A.into());
            assert_eq!(ui.drop_draft.seed(), Some(44));
            assert_eq!(ui.drop_draft.starter.as_deref(), Some(A_STARTER));
            complete(ui, &a_mash);
            let third = apply(&mut rt, A, 3);
            assert_eq!(third.len(), 2);
            assert_eq!(third[B], first[B]);
            assert_ne!(third[A], second[A]);

            drop(rt); // Disconnect the controller's inbox before joining it.
            controller.join().unwrap();
        });
    }

    #[test]
    fn milkdrop_draft_round_trips_bundled_decks_mashups_and_legacy_files() {
        for preset in [
            DropPreset::Bundled {},
            DropPreset::BundledPreset {
                name: "10-aurora-warp.milk".into(),
            },
            DropPreset::Mashup {
                seed: u64::MAX,
                dir: None,
            },
            DropPreset::MashupSlots {
                motion: "a.milk".into(),
                overlays: "b.milk".into(),
                warp: "c.milk".into(),
                comp: "d.milk".into(),
            },
            DropPreset::Mashup {
                seed: 0,
                dir: Some("/custom milk presets".into()),
            },
            DropPreset::File {
                path: "/my preset.milk".into(),
            },
            DropPreset::Directory {
                path: "/milk presets".into(),
            },
        ] {
            for (file, starter) in [
                (None, None),
                (Some("/deck b.milk"), None),
                (None, Some("07-kaleido-lotus.milk")),
            ] {
                let mut profile = crate::drop::fixture();
                profile.selected_output = DisplayTarget::Named("DP-1".into());
                profile.render.fps_cap = Some(16);
                let Engine::Drop { settings } = &mut profile.engine else {
                    unreachable!()
                };
                settings.preset = preset.clone();
                settings.deck_b = file.map(str::to_owned);
                settings.deck_b_bundled = starter.map(str::to_owned);
                settings.audio = AudioMode::Microphone;
                let draft = DropDraft::from_profile(profile.clone()).unwrap();
                assert_eq!(draft.profile().unwrap(), profile);
                let Engine::Drop { settings } = draft.engine(true).unwrap() else {
                    unreachable!()
                };
                assert_eq!(settings.audio, AudioMode::Off);
                assert_eq!(settings.preset, preset);
                assert_eq!(settings.deck_b_bundled.as_deref(), starter);
            }
        }
        assert_eq!(
            starter_label("01-everforest-pulse.milk"),
            "Everforest Pulse"
        );
        assert_eq!(starter_label("10-aurora-warp.milk"), "Aurora Warp");
    }

    #[test]
    fn dna_roll_never_changes_locked_slots_and_keeps_draft_and_preview_in_sync() {
        let mut draft = DropDraft::default();
        draft.preset = PresetMode::Dna;
        let names = ["a.milk", "b.milk", "c.milk", "d.milk"];
        draft.dna = names.map(str::to_owned);
        draft.dna_locks = [true, false, true, false];
        roll_dna(&mut draft, &names, 42);
        for (i, rolled) in draft.dna.iter().enumerate() {
            assert_eq!(rolled == names[i], draft.dna_locks[i]);
            assert!(names.contains(&rolled.as_str()));
        }
        assert_eq!(draft.engine(true).unwrap(), draft.profile().unwrap().engine);
        assert_eq!(
            DropDraft::from_profile(draft.profile().unwrap())
                .unwrap()
                .dna,
            draft.dna
        );
    }

    #[test]
    fn new_mashup_wraps_repairs_invalid_seed_and_replaces_the_silent_preview() {
        let (validator, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            workspace: Workspace::Drop,
            drop_renderer: Some("/paperdrop".into()),
            validator: Some(validator),
            window_open: true,
            ..Default::default()
        };
        s.drop_draft.preset = PresetMode::Mashup;
        s.drop_draft.mashup_seed = rune::TextEdit::new(u64::MAX.to_string());
        s.drop_draft.set_audio_intent(AudioMode::Microphone, None);
        s.request_preview();
        let Request::Preview(old) = jobs.try_recv().unwrap() else {
            unreachable!()
        };
        new_mashup(&mut s);
        assert!(old.cancelled());
        assert!(s.drop_draft.touched);
        assert_eq!(s.drop_draft.seed(), Some(0));
        s.preview_finished(old, Err("cancelled".into()));
        let Request::Preview(next) = jobs.try_recv().unwrap() else {
            unreachable!()
        };
        let Document::Drop(_, Engine::Drop { settings }) = &next.document else {
            unreachable!()
        };
        assert_eq!(settings.preset, DropPreset::Mashup { seed: 0, dir: None });
        assert_eq!(settings.audio, AudioMode::Off);

        s.drop_draft.mashup_seed = rune::TextEdit::new("not-a-seed".to_owned());
        assert!(s.drop_draft.profile().is_err());
        new_mashup(&mut s);
        assert_eq!(s.drop_draft.seed(), Some(1));
        assert!(s.drop_draft.profile().is_ok());
    }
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
                .width(None)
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
    let dual = section_card(k, "Dual-Deck & Kaleidoscope")
        .child(caption(k, "Blend mode (with Deck B)"))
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
                "Radial Split",
                "Beat Crossfade",
                "Spiral Wipe",
                "Luma Mask",
                "Kaleido Merge",
                "Wave Wipe",
                "Ring Burst",
            ],
            d.blend,
            |s, i| {
                s.drop_draft.blend = i;
                s.drop_draft.milk2_override_blend = true;
                edited(s, true);
            },
        ))
        .child(
            field(
                k,
                &d.weight,
                "Blend weight",
                "0 to 1",
                "drop-weight",
                |s| {
                    s.drop_draft.milk2_override_weight = true;
                    &mut s.drop_draft.weight
                },
                true,
            )
            .w(128.),
        )
        .children((d.preset == PresetMode::Milk2).then(|| {
            Button::new("Use .milk2 blend settings")
                .disabled(!d.milk2_override_blend && !d.milk2_override_weight)
                .on_press(|s: &mut Settings| {
                    s.drop_draft.milk2_override_blend = false;
                    s.drop_draft.milk2_override_weight = false;
                    s.drop_draft.blend = 0;
                    s.drop_draft.weight = rune::TextEdit::new("0.5");
                    edited(s, true);
                })
                .build(k)
                .key("drop-milk2-blend-reset")
                .press_on_return()
        }))
        .child(caption(k, "Kaleidoscope"))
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
        ));
    let grade = section_card(k, "Post-FX / Color Grade")
        .child(caption(k, "Mirror"))
        .child(choices(
            k,
            "Mirror",
            "drop-mirror",
            &["Off", "Horizontal", "Vertical", "Quad"],
            d.mirror,
            |s, i| {
                s.drop_draft.mirror = i;
                edited(s, true);
            },
        ))
        .child(
            row()
                .gap(space::S2)
                .flex_wrap()
                .child(
                    field(
                        k,
                        &d.hue,
                        "Hue (degrees)",
                        "0 to 360",
                        "drop-hue",
                        |s| &mut s.drop_draft.hue,
                        true,
                    )
                    .w(128.),
                )
                .child(
                    field(
                        k,
                        &d.saturation,
                        "Saturation",
                        "0 to 2",
                        "drop-saturation",
                        |s| &mut s.drop_draft.saturation,
                        true,
                    )
                    .w(128.),
                )
                .child(
                    field(
                        k,
                        &d.bloom,
                        "Bloom (0–1)",
                        "0 to 1",
                        "drop-bloom",
                        |s| &mut s.drop_draft.bloom,
                        true,
                    )
                    .w(128.),
                )
                .child(
                    field(
                        k,
                        &d.vignette,
                        "Vignette (0–1)",
                        "0 to 1",
                        "drop-vignette",
                        |s| &mut s.drop_draft.vignette,
                        true,
                    )
                    .w(128.),
                )
                .child(
                    field(
                        k,
                        &d.chromatic,
                        "Chromatic (0–1)",
                        "0 to 1",
                        "drop-chromatic",
                        |s| &mut s.drop_draft.chromatic,
                        true,
                    )
                    .w(128.),
                )
                .child(
                    field(
                        k,
                        &d.brightness,
                        "Brightness",
                        "0 to 2",
                        "drop-brightness",
                        |s| &mut s.drop_draft.brightness,
                        true,
                    )
                    .w(128.),
                ),
        )
        .child(
            row()
                .gap(space::S2)
                .flex_wrap()
                .child(
                    field(
                        k,
                        &d.duration,
                        if d.playlist() && d.cycle_mode != CycleMode::Legacy {
                            "Preset duration for previews and exports (seconds)"
                        } else {
                            "Preset duration (seconds)"
                        },
                        "30",
                        "drop-duration",
                        |s| &mut s.drop_draft.duration,
                        true,
                    )
                    .w(180.),
                )
                .child(
                    field(
                        k,
                        &d.beat,
                        "Beat sensitivity",
                        "1",
                        "drop-beat",
                        |s| &mut s.drop_draft.beat,
                        true,
                    )
                    .w(128.),
                ),
        );
    let motion = section_card(k, "Motion")
        .child(field(k, &d.speed, "Speed (0.25 to 3)", "1.0", "drop-speed", |s| &mut s.drop_draft.speed, true))
        .children(d.hardcut_available().then(|| choices(k, "Hardcut", "drop-hardcut", &["Off", "Soft", "Medium", "Punchy"],
            DropHardcut::CHOICES.iter().position(|&h| h == d.hardcut).unwrap(), |s, i| {
                s.drop_draft.hardcut = DropHardcut::CHOICES[i];
                edited(s, false);
            },
        )))
        .child(caption(k, "Hardcut switches presets on strong beats during wallpaper playback. It needs a playlist and audio or a beat clock."));
    let hardware = section_card(k, "Hardware & Display")
        .children(
            (s.per_monitor || crate::displays::replacing_assignments(s))
                .then(|| crate::displays::wallpaper_targets(s, k)),
        )
        .children((!s.per_monitor).then(|| display_choices(s, k)))
        .child(
            field(
                k,
                &d.rate,
                "FPS cap (optional)",
                "1 to 240",
                "drop-fps-cap",
                |s| &mut s.drop_draft.rate,
                false,
            )
            .w(160.),
        );
    col()
        .min_w(0.)
        .gap(space::S2)
        .child(preview_card(s, k, 272.))
        .child(dual)
        .child(grade)
        .child(motion)
        .child(hardware)
}
