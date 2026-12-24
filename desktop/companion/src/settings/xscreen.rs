// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use papertoy_profile_store::PaperXSettings;

pub(crate) struct Draft {
    pub(super) hack: String,
    fps: rune::TextEdit,
    scale: rune::TextEdit,
    search: rune::TextEdit,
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
        Self {
            hack: settings.hack,
            fps: rune::TextEdit::new(settings.fps.to_string()),
            scale: rune::TextEdit::new((f32::from(settings.render_scale) * 100.).to_string()),
            search: Default::default(),
            output,
            touched: false,
        }
    }

    pub(super) fn preview_engine(&self) -> Engine {
        // paperx's preview has its own fixed frame size and rate; edits to
        // wallpaper-only tuning neither restart it nor hide a valid frame.
        Engine::PaperX {
            settings: PaperXSettings {
                hack: self.hack.clone(),
                ..Default::default()
            },
        }
    }

    pub(super) fn profile(&self) -> Result<ConfirmedProfile, &'static str> {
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
        let profile = ConfirmedProfile {
            engine: Engine::PaperX {
                settings: PaperXSettings {
                    hack: self.hack.clone(),
                    fps,
                    render_scale: (scale / 100.).into(),
                },
            },
            selected_output: self.output.clone(),
            render: Default::default(),
            overrides: Default::default(),
        };
        profile.validate()?;
        Ok(profile)
    }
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
    let query = query.trim().to_lowercase();
    hacks.iter().filter(move |hack| {
        [&hack.id, &hack.label, &hack.description]
            .iter()
            .any(|v| v.to_lowercase().contains(&query))
    })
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
    pane = pane.child(
        section_card(k, "XScreenSaver settings")
            .child(caption(k, &format!("Selected hack: {}", d.hack)))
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
            .children(d.profile().err().map(|message| caption(k, message)))
            .child(
                Button::new("Start XScreenSaver now")
                    .disabled(d.profile().is_err() || s.quiet.blocks_playback() || s.quiet_starting)
                    .on_press(|s: &mut Settings| {
                        if let Ok(profile) = s.paperx_draft.profile() {
                            s.queue_screensaver(Action::StartPaperXScreensaver(profile.engine));
                        }
                    })
                    .build(k)
                    .key("paperx-screensaver")
                    .press_on_return(),
            )
            .children(
                (!s.manual_screensaver_notice.is_empty()).then(|| {
                    caption(k, &s.manual_screensaver_notice).live_region(LiveRegion::Polite)
                }),
            ),
    );
    pane.child(preview_card(s, k, 384.))
}
