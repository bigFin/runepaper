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
    incomplete: bool,
}

impl Discovery {
    pub fn install(self, s: &mut Settings) {
        s.outputs = self.names;
        s.output_sizes = self.sizes;
        s.incomplete_outputs = self.incomplete;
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
    Discovery {
        // All Displays includes unnamed and ambiguous connectors too. Never
        // infer their dimensions from the subset that can be addressed.
        incomplete: sizes.len() != displays.len(),
        names,
        sizes,
    }
}

const UNKNOWN: &str = "Percentage presets need a connected display with a known size.";
pub type Reference<'a> = Result<(&'a str, [u32; 2]), &'static str>;

impl Settings {
    pub fn connector_reference<'a>(&self, name: &'a str) -> Reference<'a> {
        self.output_sizes
            .get(name)
            .map(|&size| (name, size))
            .ok_or(UNKNOWN)
    }

    // Shader and screensaver saves are global, not tied to a wallpaper target.
    pub fn reference_display(&self) -> Reference<'_> {
        self.outputs
            .iter()
            .find_map(|n| self.connector_reference(n).ok())
            .ok_or(UNKNOWN)
    }

    pub fn wallpaper_reference(&self) -> Reference<'_> {
        match self.output.as_ref().ok_or(UNKNOWN)? {
            DisplayTarget::Named(n) => self.connector_reference(n),
            DisplayTarget::All if self.incomplete_outputs => Err(UNKNOWN),
            DisplayTarget::All => {
                let (_, size) = self.reference_display()?;
                for n in &self.outputs {
                    if self.connector_reference(n)?.1 != size {
                        return Err(
                            "Display sizes differ. Choose percentage presets in per-display overrides.",
                        );
                    }
                }
                Ok(("All Displays", size))
            }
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
            quality: Quality::loaded(p.resolution),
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
    pub fn preferences(&self, reference: Reference<'_>) -> Result<RenderPreferences, &'static str> {
        self.quality.resolve(
            reference.map(|(_, size)| size),
            &self.size.text,
            self.capped.then_some(&self.rate.text),
        )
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
    let mut caption = String::new();
    for (q, label) in [
        (Quality::Native, native_label),
        (Quality::Balanced, "Balanced (75%)"),
        (Quality::Economy, "Economy (50%)"),
        (Quality::Custom, "Custom"),
    ] {
        let pixels = q.resolve(reference.map(|(_, size)| size), custom, None);
        let disabled = q.percent().is_some() && pixels.is_err();
        let select = select.clone();
        buttons = buttons.child(
            choice_button(label, q == quality)
                .disabled(disabled)
                .on_press(move |s: &mut Settings| select(s, q))
                .build(k)
                .key(format!("{key}:{label}"))
                .press_on_return(),
        );
        if q == quality {
            caption = match (pixels.map(|p| p.resolution), reference) {
                (Ok(Some([w, h])), _) if q == Quality::Custom => {
                    format!("Fixed render size · {w}×{h}")
                }
                (Ok(Some([w, h])), Ok((name, _))) => format!("{label} · {w}×{h} · {name}"),
                (Ok(None), Ok((name, [w, h]))) => format!("Preset reference · {w}×{h} · {name}"),
                (Err(message), _) | (_, Err(message)) => message.into(),
            };
        }
    }
    if quality == Quality::Custom
        && let Err(message) = reference
    {
        caption.push_str(" · ");
        caption.push_str(message);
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
                "Display rate"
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
        if s.output == Some(DisplayTarget::All) {
            selector = selector.child(
                choice_with_tx(k, "Overrides", false, |s, tx| {
                    s.editing_overrides = true;
                    tx.focus("display-overrides", true);
                })
                .key("display-overrides"),
            );
        }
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
    fn all_needs_uniform_physical_pixels_and_disconnect_never_becomes_native() {
        let mut s = Settings {
            output: Some(DisplayTarget::All),
            ..Default::default()
        };
        let d = Draft {
            quality: Quality::Balanced,
            ..Default::default()
        };
        let primary = monitor("DP-2", (1920, 1080), true);
        assert!(d.preferences(s.wallpaper_reference()).is_err());
        for other in [(0, 1080), (3840, 2160), (1920, 1080)] {
            discover(&[monitor("DP-1", other, false), primary.clone()]).install(&mut s);
            assert_eq!(s.reference_display(), Ok(("DP-2", [1920, 1080])));
            let all = d.preferences(s.wallpaper_reference());
            match other.0 {
                0 => assert_eq!(all, Err(UNKNOWN)),
                3840 => assert!(all.unwrap_err().contains("overrides")),
                _ => assert_eq!(all.unwrap().resolution, Some([1440, 810])),
            }
            assert_eq!(
                d.preferences(s.connector_reference("DP-2"))
                    .unwrap()
                    .resolution,
                Some([1440, 810])
            );
        }
        let mut unnamed = monitor("DP-1", (2560, 1440), false);
        unnamed.name = None;
        discover(&[primary.clone(), unnamed]).install(&mut s);
        assert_eq!(s.wallpaper_reference(), Err(UNKNOWN));
        s.output = Some(DisplayTarget::Named("DP-2".into()));
        discover(&[monitor("DP-1", (2560, 1440), true)]).install(&mut s);
        assert_eq!(d.preferences(s.wallpaper_reference()), Err(UNKNOWN));
        assert_eq!(
            Draft::default()
                .preferences(s.connector_reference("DP-2"))
                .unwrap(),
            RenderPreferences::default()
        );
        discover(&[primary]).install(&mut s);
        let p = d.preferences(s.wallpaper_reference()).unwrap();
        assert_eq!(p.resolution, Some([1440, 810]));
        assert_eq!(Draft::from(p).quality, Quality::Custom);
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
            assert!(d.preferences(Err(UNKNOWN)).is_err(), "{size}");
        }
        d.quality = Quality::Native;
        for rate in ["", "0", "361", "-1", "30.5", "+30", "nan"] {
            d.rate = TextEdit::new(rate);
            assert!(d.preferences(Err(UNKNOWN)).is_err(), "{rate}");
        }
        d.capped = false;
        assert_eq!(
            d.preferences(Err(UNKNOWN)).unwrap(),
            RenderPreferences::default()
        );
        let p = RenderPreferences {
            resolution: Some([7680, 4320]),
            fps_cap: Some(360),
        };
        assert_eq!(Draft::from(p).preferences(Err(UNKNOWN)).unwrap(), p);
    }
}
