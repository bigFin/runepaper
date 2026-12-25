// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use papertoy_profile_store::{
    DEFAULT_BEAT_CLOCK_PORT, MAX_PAPERX_TRANSITION_MS, PaperXCategory, PaperXRotation,
    PaperXSettings,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Fixed,
    Seconds,
    Bars,
}
const MODES: [(&str, Mode); 3] = [
    ("Fixed hack", Mode::Fixed),
    ("Every N seconds", Mode::Seconds),
    ("Every N bars", Mode::Bars),
];
const CATEGORIES: [(&str, PaperXCategory); 3] = [
    ("All", PaperXCategory::All),
    ("2D", PaperXCategory::Only2d),
    ("OpenGL", PaperXCategory::OnlyGl),
];

pub(crate) struct Draft {
    pub(super) hack: String,
    fps: rune::TextEdit,
    scale: rune::TextEdit,
    transition: rune::TextEdit,
    search: rune::TextEdit,
    pub(super) mode: Mode,
    category: PaperXCategory,
    exclusions: rune::TextEdit,
    seconds: rune::TextEdit,
    bars: rune::TextEdit,
    port: rune::TextEdit,
    clock: crate::audio_editor::BeatClockDraft,
    audio: usize,
    audio_app: rune::TextEdit,
    fx: [f32; 3],
    pub(super) test_beat: bool,
    pub(super) output: DisplayTarget,
    pub(super) touched: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Self::new(PaperXSettings::default(), DisplayTarget::All)
    }
}

impl Draft {
    pub(crate) fn hack(&self) -> &str {
        &self.hack
    }

    pub(crate) fn new(settings: PaperXSettings, output: DisplayTarget) -> Self {
        let fx = settings.fx();
        let (mode, seconds, bars, port) = match settings.rotation {
            PaperXRotation::Fixed => (Mode::Fixed, 60, 4, DEFAULT_BEAT_CLOCK_PORT),
            PaperXRotation::IntervalSeconds(n) => (Mode::Seconds, n, 4, DEFAULT_BEAT_CLOCK_PORT),
            PaperXRotation::BeatBars { bars, port } => (Mode::Bars, 60, bars, port),
        };
        Self {
            hack: settings.hack,
            fps: rune::TextEdit::new(settings.fps.to_string()),
            scale: rune::TextEdit::new((f32::from(settings.render_scale) * 100.).to_string()),
            transition: rune::TextEdit::new(settings.transition_ms.to_string()),
            search: Default::default(),
            mode,
            category: settings.category,
            exclusions: rune::TextEdit::new(settings.excluded_hacks.join(", ")),
            seconds: rune::TextEdit::new(seconds.to_string()),
            bars: rune::TextEdit::new(bars.to_string()),
            port: rune::TextEdit::new(port.to_string()),
            clock: settings.beat_clock.into(),
            audio: source_index(settings.audio_mode, settings.audio_app.as_deref()),
            audio_app: rune::TextEdit::new(settings.audio_app.unwrap_or_default()),
            fx,
            test_beat: false,
            output,
            touched: false,
        }
    }

    pub(super) fn set_audio_intent(&mut self, audio: AudioMode, app: Option<String>) {
        self.audio = source_index(audio, app.as_deref());
        self.audio_app = rune::TextEdit::new(app.unwrap_or_default());
    }

    pub(crate) fn preview_engine(&self) -> Engine {
        // paperx's preview has its own fixed frame size and rate; edits to
        // wallpaper-only tuning neither restart it nor hide a valid frame.
        Engine::PaperX {
            settings: PaperXSettings {
                hack: self.hack.clone(),
                beat_pulse: self.fx[0],
                beat_glow: self.fx[1],
                vignette: self.fx[2],
                ..Default::default()
            },
        }
    }

    pub(super) fn profile(&self) -> Result<ConfirmedProfile, &'static str> {
        let mut settings = self.fixed_settings()?;
        settings.audio_mode = match self.audio {
            1 | 2 => AudioMode::SystemPlayback,
            3 => AudioMode::Microphone,
            _ => AudioMode::Off,
        };
        if self.audio == 2 {
            let name = crate::audio_app::name(settings.audio_mode, &self.audio_app);
            settings.audio_app = Some(name.ok_or("Choose or enter a playback app name.")?);
        }
        if self.mode != Mode::Bars {
            settings.beat_clock = self.clock.settings()?;
        }
        settings.rotation = match self.mode {
            Mode::Fixed => PaperXRotation::Fixed,
            Mode::Seconds => PaperXRotation::IntervalSeconds(
                self.seconds
                    .text
                    .trim()
                    .parse()
                    .map_err(|_| "Enter a rotation interval from 5 to 86400 seconds.")?,
            ),
            Mode::Bars => PaperXRotation::BeatBars {
                bars: self
                    .bars
                    .text
                    .trim()
                    .parse()
                    .map_err(|_| "Enter a rotation interval from 1 to 64 bars.")?,
                port: self
                    .port
                    .text
                    .trim()
                    .parse()
                    .map_err(|_| "Enter a beat clock port from 1024 to 65535.")?,
            },
        };
        if !settings.rotation.is_fixed() {
            settings.category = self.category;
            let exclusions = self.exclusions.text.trim();
            if !exclusions.is_empty() {
                settings.excluded_hacks =
                    exclusions.split(',').map(|id| id.trim().into()).collect();
            }
        }
        let profile = ConfirmedProfile {
            engine: Engine::PaperX { settings },
            selected_output: self.output.clone(),
            render: Default::default(),
            overrides: Default::default(),
        };
        profile.validate()?;
        Ok(profile)
    }

    fn fixed_settings(&self) -> Result<PaperXSettings, &'static str> {
        let fps = self
            .fps
            .text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|v| (1..=60).contains(v))
            .ok_or("Enter an FPS from 1 to 60.")?;
        let scale = self
            .scale
            .text
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| (25. ..=100.).contains(v))
            .ok_or("Enter a render scale from 25% to 100%.")?;
        Ok(PaperXSettings {
            hack: self.hack.clone(),
            fps,
            render_scale: (scale / 100.).into(),
            transition_ms: self
                .transition
                .text
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|v| *v <= MAX_PAPERX_TRANSITION_MS)
                .ok_or("Enter a transition duration from 0 to 2000 milliseconds.")?,
            beat_pulse: self.fx[0],
            beat_glow: self.fx[1],
            vignette: self.fx[2],
            ..Default::default()
        })
    }
}

pub(super) fn clear_search(s: &mut Settings, tx: &mut Tx) -> bool {
    if s.paperx_draft.search.text.is_empty() {
        return false;
    }
    s.paperx_draft.search = Default::default();
    tx.focus("paperx-search", true);
    true
}

fn source_index(mode: AudioMode, app: Option<&str>) -> usize {
    match mode {
        AudioMode::SystemPlayback if app.is_some() => 2,
        AudioMode::SystemPlayback => 1,
        AudioMode::Microphone => 3,
        _ => 0,
    }
}

fn audio_changed(s: &mut Settings) {
    s.invalidate_microphone_prompt();
    s.mark_audio_edit(AudioEdit::PaperXMode);
    s.paperx_draft.touched = true;
}

fn audio_effects(s: &Settings, k: &Kit) -> El {
    use rune_kit::{Checkbox, SegmentedControl, Slider};
    let d = &s.paperx_draft;
    let mut card = section_card(k, "PaperX Audio & Beat Effects")
        .child(SegmentedControl::new(&["Off", "Desktop audio", "Specific app", "Microphone"], Some(d.audio))
            .label("PaperX audio source").fit().on_pick(|s: &mut Settings, i, _| {
                audio_changed(s);
                s.paperx_draft.audio = i;
            }).build(k).key("paperx-audio-source"))
        .children((d.audio == 2).then(|| crate::audio_app::picker(
            s, k, "paperx-audio-app", &d.audio_app, |s| &mut s.paperx_draft.audio_app, audio_changed,
        )))
        .child(caption(k, "PaperX audio and the beat clock cannot run together. Bar rotation requires the beat clock. Microphone capture requires confirmation before it starts."));
    if d.mode != Mode::Bars {
        card = card
            .child(
                Checkbox::new(d.clock.enabled)
                    .label("PaperX beat clock")
                    .on_toggle(|s: &mut Settings| {
                        audio_changed(s);
                        s.paperx_draft.clock.enabled = !s.paperx_draft.clock.enabled;
                    })
                    .build(k)
                    .key("paperx-clock"),
            )
            .children(d.clock.enabled.then(|| {
                TextInput::new(&d.clock.port)
                    .label("PaperX beat clock port")
                    .on_edit(|s: &mut Settings| &mut s.paperx_draft.clock.port)
                    .on_change(|s: &mut Settings, _| audio_changed(s))
                    .build(k)
                    .key("paperx-clock-port")
            }));
    }
    for (i, title) in ["Beat Pulse", "Beat Glow", "Vignette"]
        .into_iter()
        .enumerate()
    {
        card = card.child(
            Slider::new(format!("paperx-fx-{i}"), d.fx[i])
                .label(title)
                .step(0.05)
                .on_change(move |s: &mut Settings, value, done| {
                    s.paperx_draft.fx[i] = value;
                    s.paperx_draft.touched = true;
                    if done {
                        s.invalidate_microphone_prompt();
                        s.request_preview();
                    }
                })
                .build(k),
        );
    }
    card.child(
        Checkbox::new(d.test_beat)
            .label("PaperX preview test beat")
            .on_toggle(|s: &mut Settings| {
                s.paperx_draft.test_beat = !s.paperx_draft.test_beat;
                s.request_preview();
            })
            .build(k)
            .key("paperx-preview-test-beat"),
    )
}

pub(super) fn choice(s: &Settings, k: &Kit) -> El {
    Button::new("XScreenSaver (paperx)")
        .pressed(s.workspace == Workspace::PaperX)
        .on_press(|s: &mut Settings| s.switch_workspace(Workspace::PaperX))
        .build(k)
        .key("paperx-engine")
        .press_on_return()
}

fn matching<'a>(
    hacks: &'a [crate::paperx::Hack],
    query: &'a str,
) -> impl Iterator<Item = &'a crate::paperx::Hack> {
    let query = Search::new(query);
    hacks.iter().filter(move |hack| {
        let category = match hack.category {
            Some(PaperXCategory::Only2d) => "2D",
            Some(PaperXCategory::OnlyGl) => "OpenGL GL 3D",
            _ => "uncategorized",
        };
        query.matches([hack.id.as_str(), &hack.label, &hack.description, category])
    })
}

#[test]
fn paperx_queries_use_ids_labels_descriptions_and_category() {
    let list = [crate::paperx::Hack {
        id: "organic-orbit".into(),
        label: "Slow Stars".into(),
        description: "Cloud and mist".into(),
        category: Some(PaperXCategory::OnlyGl),
    }];
    assert_eq!(matching(&list, "orbit stars mist opengl").count(), 1);
    assert_eq!(matching(&list, "stars 2d").count(), 0);
}

fn select(s: &mut Settings, id: String) {
    s.paperx_draft.hack = id;
    s.paperx_draft.touched = true;
    s.request_preview();
    s.sync_live_preview();
}

pub(super) fn library(s: &Settings, k: &Kit) -> El {
    let mut pane = col()
        .min_w(0.)
        .gap(space::S2)
        .child(library_source(s, k))
        .child(native_sources(s, k))
        .child(scenes_bar(s, k));
    if s.paperx_renderer.is_none() {
        return pane.child(caption(k, crate::paperx::MISSING).live_region(LiveRegion::Polite));
    }
    let hacks = match s.paperx_catalog.as_ref() {
        Some(Ok(hacks)) => hacks,
        Some(Err(message)) => {
            return pane.child(caption(k, message).live_region(LiveRegion::Polite));
        }
        None => return pane.child(caption(k, "Loading XScreenSaver hacks…")),
    };
    let query = &s.paperx_draft.search;
    let shown: Vec<_> = matching(hacks, &query.text).collect();
    pane = pane
        .child(
            TextInput::new(query)
                .label("Search hacks")
                .placeholder("Search hacks")
                .on_edit(|s: &mut Settings| &mut s.paperx_draft.search)
                .build(k)
                .key("paperx-search"),
        )
        .child(
            Button::new("Random")
                .disabled(!shown.iter().any(|h| h.id != s.paperx_draft.hack))
                .on_press(|s: &mut Settings| {
                    if let Some(Ok(hacks)) = &s.paperx_catalog
                        && let Some(h) =
                            favorites::shuffle(matching(hacks, &s.paperx_draft.search.text), |h| {
                                h.id == s.paperx_draft.hack
                            })
                    {
                        select(s, h.id.clone());
                    }
                })
                .build(k)
                .key("paperx-random")
                .press_on_return(),
        )
        .child(caption(
            k,
            &format!("{} of {} hacks", shown.len(), hacks.len()),
        ));
    for hack in shown {
        let id = hack.id.clone();
        pane = pane.child(
            col()
                .gap(space::S1)
                .child(
                    Button::new(&hack.label)
                        .pressed(s.paperx_draft.hack == hack.id)
                        .on_press(move |s: &mut Settings| select(s, id.clone()))
                        .build(k)
                        .key(format!("paperx-hack:{}", hack.id))
                        .press_on_return(),
                )
                .children(hack.category.and_then(|category| match category {
                    PaperXCategory::Only2d => Some(caption(k, "2D")),
                    PaperXCategory::OnlyGl => Some(caption(k, "OpenGL")),
                    PaperXCategory::All => None,
                }))
                .child(caption(k, &hack.description)),
        );
    }
    pane
}

pub(super) fn details(s: &Settings, k: &Kit) -> El {
    let mut pane = col().min_w(0.).gap(space::S2);
    if s.paperx_renderer.is_none() {
        return pane;
    }
    let d = &s.paperx_draft;
    let mut targets = row().flex_wrap().gap(space::S2);
    if !s.per_monitor {
        for output in std::iter::once(DisplayTarget::All).chain(
            s.outputs
                .iter()
                .filter(|_| crate::displays::legacy_target_choices(s))
                .cloned()
                .map(DisplayTarget::Named),
        ) {
            let label = output.label().to_owned();
            targets = targets.child(crate::displays::choice(
                k,
                &label,
                d.output == output,
                move |s| {
                    s.paperx_draft.output = output.clone();
                    s.paperx_draft.touched = true;
                },
            ));
        }
        targets = targets.child(crate::displays::per_monitor_choice(s, k));
    }
    pane =
        pane.child(
            section_card(k, "XScreenSaver settings")
                .child(caption(k, &format!("Selected hack: {}", d.hack)))
                .child(rotation_controls(d, k))
                .child(targets)
                .children(
                    (s.per_monitor || crate::displays::replacing_assignments(s))
                        .then(|| crate::displays::wallpaper_targets(s, k)),
                )
                .child(caption(k, "FPS (1–60)"))
                .child(
                    TextInput::new(&d.fps)
                        .label("XScreenSaver FPS")
                        .on_edit(|s: &mut Settings| &mut s.paperx_draft.fps)
                        .build(k)
                        .key("paperx-fps")
                        .w(110.),
                )
                .child(caption(k, "Render scale (25–100%)"))
                .child(
                    TextInput::new(&d.scale)
                        .label("XScreenSaver render scale percent")
                        .on_edit(|s: &mut Settings| &mut s.paperx_draft.scale)
                        .build(k)
                        .key("paperx-scale")
                        .w(110.),
                )
                .child(caption(
                    k,
                    "Hack crossfade (0–2000 ms, 0 switches instantly)",
                ))
                .child(
                    TextInput::new(&d.transition)
                        .label("Hack crossfade in milliseconds")
                        .on_edit(|s: &mut Settings| {
                            s.paperx_draft.touched = true;
                            &mut s.paperx_draft.transition
                        })
                        .build(k)
                        .key("paperx-transition")
                        .w(110.),
                )
                .children(d.profile().err().map(|message| caption(k, message)))
                .child(
                    Button::new("Start XScreenSaver now")
                        .disabled(
                            d.fixed_settings().is_err()
                                || s.quiet.blocks_playback()
                                || s.quiet_starting,
                        )
                        .on_press(|s: &mut Settings| {
                            if let Ok(settings) = s.paperx_draft.fixed_settings() {
                                s.queue_screensaver(Action::StartPaperXScreensaver(
                                    Engine::PaperX { settings },
                                ));
                            }
                        })
                        .build(k)
                        .key("paperx-screensaver")
                        .press_on_return(),
                )
                .children((!s.manual_screensaver_notice.is_empty()).then(|| {
                    caption(k, &s.manual_screensaver_notice).live_region(LiveRegion::Polite)
                })),
        );
    pane.child(audio_effects(s, k))
        .child(preview_card(s, k, 384.))
}

fn rotation_controls(d: &Draft, k: &Kit) -> El {
    use rune_kit::SegmentedControl;
    let input = |edit, label, key, field: fn(&mut Draft) -> &mut rune::TextEdit| {
        TextInput::new(edit)
            .label(label)
            .placeholder(label)
            .on_edit(move |s: &mut Settings| {
                s.paperx_draft.touched = true;
                field(&mut s.paperx_draft)
            })
            .build(k)
            .key(key)
    };
    let pane = col().gap(space::S2).child(caption(k, "Mode")).child(
        SegmentedControl::new(
            &MODES.map(|(label, _)| label),
            MODES.iter().position(|(_, mode)| *mode == d.mode),
        )
        .label("XScreenSaver mode")
        .fit()
        .on_pick(|s: &mut Settings, i, _| {
            s.paperx_draft.mode = MODES[i].1;
            s.paperx_draft.touched = true;
        })
        .build(k)
        .key("paperx-mode"),
    );
    if d.mode == Mode::Fixed {
        return pane;
    }
    let pane = pane
        .child(caption(k, "Rotation starts with a random matching hack. Previews and screensavers use the selected hack instead."))
        .child(caption(k, "Category"))
        .child(SegmentedControl::new(&CATEGORIES.map(|(label, _)| label), CATEGORIES.iter().position(|(_, c)| *c == d.category))
            .label("XScreenSaver category").fit().on_pick(|s: &mut Settings, i, _| {
                s.paperx_draft.category = CATEGORIES[i].1;
                s.paperx_draft.touched = true;
            }).build(k).key("paperx-category"))
        .child(caption(k, "Excluded hacks (comma-separated IDs)"))
        .child(input(&d.exclusions, "Excluded hacks", "paperx-exclusions", |d| &mut d.exclusions));
    if d.mode == Mode::Seconds {
        pane.child(caption(k, "Seconds between rotations (5–86400)"))
            .child(input(
                &d.seconds,
                "Rotation seconds",
                "paperx-seconds",
                |d| &mut d.seconds,
            ))
    } else {
        pane.child(caption(k, "At the bar boundary, PaperX starts warming the next hack and switches once it is ready."))
            .child(caption(k, "Bars between rotations (1–64)"))
            .child(input(&d.bars, "Rotation bars", "paperx-bars", |d| &mut d.bars))
            .child(caption(k, "Beat clock port (1024–65535)"))
            .child(input(&d.port, "XScreenSaver beat clock port", "paperx-beat-port", |d| &mut d.port))
    }
}

#[test]
fn crossfade_draft_round_trips_without_replacing_preview() {
    let settings = PaperXSettings {
        transition_ms: 400,
        rotation: PaperXRotation::BeatBars {
            bars: 2,
            port: 41926,
        },
        ..Default::default()
    };
    let mut draft = Draft::new(settings.clone(), DisplayTarget::All);
    let profile = draft.profile().unwrap();
    assert_eq!(crate::paperx::settings(&profile.engine).unwrap(), &settings);
    let preview = draft.preview_engine();
    assert_eq!(crate::paperx::settings(&preview).unwrap().transition_ms, 0);
    draft.transition = rune::TextEdit::new("2001");
    assert!(draft.profile().is_err());
    assert_eq!(draft.preview_engine(), preview);
}
