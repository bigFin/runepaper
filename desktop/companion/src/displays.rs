//! Target membership is independent of the connector whose preferences are being edited.
use crate::render_preferences::{Policy, Quality};
use crate::settings::{Preference, Settings};
use papertoy_profile_store::{DisplayTarget, RenderPreferences};
use rune::tok::space;
use rune::{El, TextEdit, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};
use std::collections::BTreeMap;

pub struct Discovery {
    names: Vec<String>,
    sizes: BTreeMap<String, [u32; 2]>,
}

impl Discovery {
    pub fn install(self, s: &mut Settings) {
        s.outputs = self.names;
        s.output_sizes = self.sizes;
    }
}

pub fn discover(displays: &[rune::Display]) -> Discovery {
    let mut monitors = displays.to_vec();
    monitors.sort_by_key(|d| (!d.primary, d.position));
    let mut names = Vec::new();
    let mut sizes = BTreeMap::new();
    for d in monitors {
        if let Some(name) = d.name.filter(|n| crate::wire::valid_output(n)) {
            // Rune reports physical pixels, even on scaled desktops.
            if d.size.0 != 0 && d.size.1 != 0 {
                sizes.insert(name.clone(), d.size.into());
            }
            names.push(name);
        }
    }
    Discovery { names, sizes }
}

pub type Reference<'a> = Option<(&'a str, [u32; 2])>;

impl Settings {
    pub fn connector_reference<'a>(&self, name: &'a str) -> Reference<'a> {
        self.output_sizes.get(name).map(|&size| (name, size))
    }

    // Shader and screensaver saves are global, not tied to a wallpaper target.
    pub fn reference_display(&self) -> Reference<'_> {
        self.outputs
            .iter()
            .find_map(|n| self.connector_reference(n))
    }

    pub fn wallpaper_reference(&self) -> Reference<'_> {
        match self.output.as_ref()? {
            DisplayTarget::Named(n) => self.connector_reference(n),
            DisplayTarget::All => None,
        }
    }
}

#[derive(Default)]
pub struct Draft {
    pub(super) quality: Quality,
    capped: bool,
    size: TextEdit,
    rate: TextEdit,
}
impl From<RenderPreferences> for Draft {
    fn from(p: RenderPreferences) -> Self {
        Self {
            quality: Quality::loaded(p),
            capped: p.fps_cap.is_some(),
            size: TextEdit::new(
                p.resolution
                    .map_or_else(String::new, |[w, h]| format!("{w}x{h}")),
            ),
            rate: TextEdit::new(p.fps_cap.map_or_else(String::new, |f| f.to_string())),
        }
    }
}
impl Draft {
    pub fn rate_only(&self) -> Result<RenderPreferences, &'static str> {
        crate::render_preferences::parse(None, self.capped.then_some(self.rate.text.as_str()))
    }
    pub fn load_rate(&mut self, p: RenderPreferences) {
        let draft = Self::from(p);
        self.capped = draft.capped;
        self.rate = draft.rate;
    }
    pub fn preferences(&self) -> Result<RenderPreferences, &'static str> {
        self.quality
            .resolve(&self.size.text, self.capped.then_some(&self.rate.text))
    }
}
pub(crate) fn choice(
    k: &Kit,
    label: &str,
    selected: bool,
    act: impl Fn(&mut Settings) + 'static,
) -> El {
    choice_with_tx(k, label, selected, move |s, _| act(s))
}
fn choice_with_tx(
    k: &Kit,
    label: &str,
    selected: bool,
    act: impl Fn(&mut Settings, &mut rune::Tx) + 'static,
) -> El {
    choice_button(label, selected)
        .on_press_tx(act)
        .build(k)
        .key(format!("display-choice:{label}"))
        .press_on_return()
}
fn choice_button(label: &str, selected: bool) -> Button {
    Button::new(label)
        .variant(if selected {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::GhostMuted
        })
        .pressed(selected)
}

fn quality_caption(
    quality: Quality,
    label: &str,
    custom: &str,
    reference: Reference<'_>,
) -> String {
    if let Some(percent) = quality.percent() {
        if let Some((name, native)) = reference {
            let [w, h] = crate::render_preferences::scaled_resolution(native, percent);
            return format!("{label} · {w}×{h} on {name}");
        }
        return format!("{label} · scales each display automatically");
    }
    match quality.resolve(custom, None) {
        Ok(p) => match p.resolution {
            Some([w, h]) => format!("Fixed render size · {w}×{h}"),
            None if label != "Native" => format!("{label} · uses the active default"),
            None => reference.map_or_else(
                || "Native size".into(),
                |(name, [w, h])| format!("Native size · {w}×{h} on {name}"),
            ),
        },
        Err(message) => message.into(),
    }
}

pub fn quality_selector(
    k: &Kit,
    key: &'static str,
    native_label: &str,
    quality: Quality,
    custom: &str,
    reference: Reference<'_>,
    select: impl Fn(&mut Settings, Quality) + Clone + 'static,
) -> El {
    let mut buttons = row().flex_wrap().gap(space::S2);
    let mut caption = match quality {
        Quality::Relative(p) => quality_caption(quality, &format!("{p}%"), custom, reference),
        _ => String::new(),
    };
    for (q, label) in [
        (Quality::Native, native_label),
        (Quality::Balanced, "Balanced (75%)"),
        (Quality::Economy, "Economy (50%)"),
        (Quality::Custom, "Custom"),
    ] {
        let select = select.clone();
        buttons = buttons.child(
            choice_button(label, q == quality)
                .on_press(move |s: &mut Settings| select(s, q))
                .build(k)
                .key(format!("{key}:{label}"))
                .press_on_return(),
        );
        if q == quality {
            caption = quality_caption(q, label, custom, reference);
        }
    }
    col()
        .gap(space::S1)
        .child(buttons)
        .child(text(caption).font(k.ty.ui).color(k.c.text_muted).wrap())
}
fn active(s: &mut Settings) -> &mut Draft {
    match &s.editing_name {
        Some(name) => s.override_drafts.get_mut(name).expect("selected editor"),
        None => &mut s.display_draft,
    }
}
fn mark_render_edit(s: &mut Settings) {
    s.edit_preference(if s.editing_name.is_some() {
        Preference::Overrides
    } else {
        Preference::Render
    });
}
fn set_target(s: &mut Settings, target: DisplayTarget) {
    if s.output.as_ref() != Some(&target) {
        s.edit_preference(Preference::Target);
        s.output = Some(target);
    }
}
fn set_quality(s: &mut Settings, value: Quality) {
    if active(s).quality != value {
        mark_render_edit(s);
        active(s).quality = value;
    }
}
fn set_capped(s: &mut Settings, value: bool) {
    if active(s).capped != value {
        mark_render_edit(s);
        active(s).capped = value;
    }
}

pub(super) fn default_rate_label(s: &Settings) -> &'static str {
    if s.pipes_selected {
        "Engine default (30 FPS)"
    } else {
        "Display rate"
    }
}

pub fn view(s: &Settings, k: &Kit) -> El {
    let caption = |v: &str| text(v).font(k.ty.ui).color(k.c.text_muted).wrap();
    let editing = s.editing_name.as_ref();
    let d = editing.map_or(&s.display_draft, |n| &s.override_drafts[n]);
    let mut targets = row().flex_wrap().gap(space::S2);
    for output in &s.outputs {
        let target = DisplayTarget::Named(output.clone());
        targets = targets.child(choice(
            k,
            if output == "All Displays" {
                "Connector: All Displays"
            } else {
                output
            },
            Some(&target) == s.output.as_ref(),
            move |s| set_target(s, target.clone()),
        ));
    }
    if let Some(DisplayTarget::Named(target)) = &s.output
        && !s.outputs.contains(target)
    {
        targets = targets.child(caption(&format!("Unavailable: {target} (still selected)")));
    }
    let reference = editing.map_or_else(|| s.wallpaper_reference(), |n| s.connector_reference(n));
    let mut sizes = col().gap(space::S1).child(quality_selector(
        k,
        "display-quality",
        if editing.is_some() {
            "Inherit size"
        } else {
            "Native"
        },
        d.quality,
        &d.size.text,
        reference,
        set_quality,
    ));
    if d.quality == Quality::Custom {
        sizes = sizes.child(
            TextInput::new(&d.size)
                .label("Render width x height")
                .placeholder("1280x720")
                .width(Some(120.))
                .on_edit(|s: &mut Settings| &mut active(s).size)
                .on_change(|s: &mut Settings, _| mark_render_edit(s))
                .build(k)
                .key("render-size"),
        );
    }
    let mut rates = row()
        .flex_wrap()
        .gap(8.)
        .child(choice(
            k,
            if editing.is_some() {
                "Inherit rate"
            } else {
                default_rate_label(s)
            },
            !d.capped,
            |s| set_capped(s, false),
        ))
        .child(choice(k, "FPS cap", d.capped, |s| set_capped(s, true)));
    if d.capped {
        rates = rates.child(
            TextInput::new(&d.rate)
                .label("Frames per second")
                .placeholder("1 to 360")
                .width(Some(110.))
                .on_edit(|s: &mut Settings| &mut active(s).rate)
                .on_change(|s: &mut Settings, _| mark_render_edit(s))
                .build(k)
                .key("fps-cap"),
        );
    }
    let mut selector = row().gap(8.).flex_wrap();
    if s.editing_overrides {
        selector = selector.child(
            choice_with_tx(k, "Defaults", editing.is_none(), |s, tx| {
                s.editing_overrides = false;
                s.editing_name = None;
                tx.focus("display-overrides", true);
            })
            .key("display-overrides"),
        );
        let mut connectors = col().gap(3.);
        for name in s
            .outputs
            .iter()
            .chain(s.override_drafts.keys().filter(|n| !s.outputs.contains(n)))
        {
            let label = if s.outputs.contains(name) {
                name.clone()
            } else {
                format!("{name} (disconnected)")
            };
            let key = name.clone();
            connectors = connectors.child(
                choice(k, &label, editing == Some(name), move |s| {
                    s.override_drafts.entry(key.clone()).or_default();
                    s.editing_name = Some(key.clone());
                })
                .key(format!("override:{name}")),
            );
        }
        selector = selector.child(connectors);
    } else {
        selector = selector
            .child(
                choice(
                    k,
                    "All Displays",
                    s.output == Some(DisplayTarget::All),
                    |s| set_target(s, DisplayTarget::All),
                )
                .key("display-policy:all"),
            )
            .child(targets);
        if !s.pipes_selected && s.output == Some(DisplayTarget::All) {
            selector = selector.child(
                choice_with_tx(k, "Overrides", false, |s, tx| {
                    s.editing_overrides = true;
                    tx.focus("display-overrides", true);
                })
                .key("display-overrides"),
            );
        }
    }
    if s.pipes_selected {
        return col()
            .gap(space::S1)
            .child(caption("Apply to"))
            .child(selector)
            .child(caption("Frame rate"))
            .child(rates);
    }
    col()
        .w_full()
        .gap(space::S1)
        .child(
            text("Display settings")
                .role("heading")
                .font(k.ty.body_medium)
                .color(k.c.text_base),
        )
        .child(caption(if s.editing_overrides {
            "Per-display overrides · choose a connector to edit"
        } else {
            "Apply to"
        }))
        .child(selector)
        .child(
            row()
                .flex_wrap()
                .gap(space::S6)
                .child(
                    col()
                        .gap(space::S1)
                        .child(caption("Render resolution"))
                        .child(sizes),
                )
                .child(
                    col()
                        .gap(space::S1)
                        .child(caption("Frame rate"))
                        .child(rates),
                ),
        )
        .children(editing.is_none().then(|| {
            col().gap(space::S1)
                .child(
                    row().flex_wrap().gap(space::S2)
                        .child(choice(k, "Use shader preferences", s.render_policy == Policy::UseShader, |s| {
                            s.render_policy = Policy::UseShader;
                        }))
                        .child(choice(k, "Override with display defaults", s.render_policy == Policy::Override, |s| {
                            s.render_policy = Policy::Override;
                        })),
                )
                .child(caption("Missing shader preferences use the display defaults. Per-display overrides take priority. Resolution does not change the monitor mode."))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn monitor(name: &str, size: (u32, u32), primary: bool) -> rune::Display {
        rune::Display {
            id: None,
            name: Some(name.into()),
            position: (0, 0),
            size,
            scale: 2.,
            primary,
        }
    }

    #[test]
    fn inherited_size_does_not_claim_native_dimensions() {
        let reference = Some(("DP-2", [1920, 1080]));
        assert_eq!(
            quality_caption(Quality::Native, "Inherit size", "", reference),
            "Inherit size · uses the active default"
        );
        assert_eq!(
            quality_caption(Quality::Native, "Native", "", reference),
            "Native size · 1920×1080 on DP-2"
        );
        assert_eq!(
            quality_caption(Quality::Native, "Native", "", None),
            "Native size"
        );
    }

    #[test]
    fn mixed_and_unknown_sizes_only_affect_the_preview() {
        let mut s = Settings {
            output: Some(DisplayTarget::All),
            ..Default::default()
        };
        for other in [(0, 1080), (3840, 2160), (1920, 1080)] {
            discover(&[
                monitor("DP-1", other, false),
                monitor("DP-2", (1920, 1080), true),
            ])
            .install(&mut s);
            assert_eq!(s.reference_display(), Some(("DP-2", [1920, 1080])));
            for (quality, percent, label) in [
                (Quality::Balanced, 75, "Balanced (75%)"),
                (Quality::Economy, 50, "Economy (50%)"),
            ] {
                let draft = Draft {
                    quality,
                    ..Default::default()
                };
                let prefs = draft.preferences().unwrap();
                assert_eq!(prefs.render_scale_percent, Some(percent));
                assert_eq!(prefs.resolution, None);
                assert_eq!(Draft::from(prefs).quality, quality);
                assert_eq!(
                    quality_caption(quality, label, "", s.wallpaper_reference()),
                    format!("{label} · scales each display automatically")
                );
            }
        }
        s.output = Some(DisplayTarget::Named("DP-2".into()));
        assert_eq!(
            quality_caption(
                Quality::Balanced,
                "Balanced (75%)",
                "",
                s.wallpaper_reference()
            ),
            "Balanced (75%) · 1440×810 on DP-2"
        );
    }
    #[test]
    fn hidden_fields_do_not_apply_and_malformed_fields_are_rejected() {
        let mut d = Draft {
            quality: Quality::Custom,
            capped: true,
            ..Default::default()
        };
        d.rate = TextEdit::new("30");
        for size in [
            "320",
            "320x",
            "0x1",
            "1x-1",
            "8x8x8",
            "8192x8192",
            "4294967295x8",
            "1x1 --output DP-2",
        ] {
            d.size = TextEdit::new(size);
            assert!(d.preferences().is_err(), "{size}");
        }
        d.quality = Quality::Native;
        for rate in ["", "0", "361", "-1", "30.5", "+30", "nan"] {
            d.rate = TextEdit::new(rate);
            assert!(d.preferences().is_err(), "{rate}");
        }
        d.capped = false;
        assert_eq!(d.preferences().unwrap(), RenderPreferences::default());
        let p = RenderPreferences {
            render_scale_percent: None,
            resolution: Some([7680, 4320]),
            fps_cap: Some(360),
        };
        assert_eq!(Draft::from(p).preferences().unwrap(), p);
    }
}
