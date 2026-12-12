//! The screensaver's own defaults, independent of wallpaper Apply.
use crate::{
    controller::Quiet,
    render_preferences::{Mode, Policy, parse},
    screensaver::ScreensaverState,
    settings::Settings,
};
use rune::{El, LiveRegion, TextEdit, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};

pub struct Draft {
    open: bool,
    policy: Policy,
    size: TextEdit,
    rate: TextEdit,
    notice: String,
}

impl Default for Draft {
    fn default() -> Self {
        Self::from(Mode::SCREENSAVER_DEFAULT)
    }
}

impl From<Mode> for Draft {
    fn from(mode: Mode) -> Self {
        Self {
            open: false,
            policy: mode.policy,
            size: TextEdit::new(
                mode.defaults
                    .resolution
                    .map_or_else(String::new, crate::lock_export::format_size),
            ),
            rate: TextEdit::new(
                mode.defaults
                    .fps_cap
                    .map_or_else(String::new, |fps| fps.to_string()),
            ),
            notice: String::new(),
        }
    }
}

impl Draft {
    fn preferences(&self) -> Result<Mode, &'static str> {
        let (size, rate) = (self.size.text.trim(), self.rate.text.trim());
        Ok(Mode {
            policy: self.policy,
            defaults: parse(
                (!size.is_empty()).then_some(size),
                (!rate.is_empty()).then_some(rate),
            )?,
        })
    }
}

fn save(s: &mut Settings) {
    s.screensaver_settings.notice = match s.screensaver_settings.preferences() {
        Ok(mode) => match s.render_preferences.save_screensaver(mode) {
            Ok(()) => "Screensaver defaults saved. Wallpaper unchanged.".into(),
            Err(message) => message,
        },
        Err(message) => message.into(),
    };
}

pub fn view(s: &Settings, k: &Kit) -> El {
    let d = &s.screensaver_settings;
    let caption = |v: &str| text(v).wrap().font(k.ty.ui).color(k.c.text_muted);
    let status = match (s.screensaver_enabled, s.quiet) {
        (ScreensaverState::Disabled, _) => "Screensaver is off.",
        (ScreensaverState::Unavailable, _) => {
            "Screensaver state is unreadable. Idle launches are blocked."
        }
        (ScreensaverState::Enabled, Quiet::On) => {
            "Screensaver is on, but Quiet mode blocks idle launches."
        }
        (ScreensaverState::Enabled, Quiet::Unavailable) => {
            "Screensaver is on, but idle launches are blocked because Quiet mode is unavailable."
        }
        (ScreensaverState::Enabled, Quiet::Off) => {
            "Screensaver is on. Your idle manager starts it."
        }
    };
    let section = col()
        .w_full()
        .gap(6.)
        .child(
            Button::new("Screensaver")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut Settings| {
                    s.screensaver_settings.open = !s.screensaver_settings.open
                })
                .build(k)
                .key("screensaver-settings-section")
                .press_on_return()
                .expanded(d.open),
        )
        .child(
            caption(status)
                .key("screensaver-enable-status")
                .live_region(LiveRegion::Polite),
        )
        .children((!s.screensaver_toggle_notice.is_empty()).then(|| {
            caption(&s.screensaver_toggle_notice)
                .key("screensaver-toggle-notice")
                .live_region(LiveRegion::Polite)
        }));
    if !d.open {
        return section;
    }
    section
        .child(
            row().child(
                Button::new(s.screensaver_enabled.toggle_label())
                    .variant(ButtonVariant::Neutral)
                    .disabled(s.playback_switch_disabled())
                    .on_press(Settings::toggle_screensaver_enabled)
                    .build(k)
                    .key("screensaver-toggle")
                    .press_on_return(),
            ),
        )
        .child(caption(
            "Used the next time the screensaver starts. Blank defaults mean native size or display rate.",
        ))
        .child(
            row()
                .flex_wrap()
                .gap(8.)
                .child(
                    crate::displays::choice(
                        k,
                        "Use shader preferences for screensaver",
                        d.policy == Policy::UseShader,
                        |s| s.screensaver_settings.policy = Policy::UseShader,
                    )
                    .key("screensaver-policy-shader"),
                )
                .child(
                    crate::displays::choice(
                        k,
                        "Use screensaver defaults only",
                        d.policy == Policy::Override,
                        |s| s.screensaver_settings.policy = Policy::Override,
                    )
                    .key("screensaver-policy-defaults"),
                ),
        )
        .child(
            row()
                .flex_wrap()
                .gap(8.)
                .child(
                    TextInput::new(&d.size)
                        .label("Screensaver width x height")
                        .placeholder("Native")
                        .width(Some(130.))
                        .on_edit(|s: &mut Settings| &mut s.screensaver_settings.size)
                        .build(k)
                        .key("screensaver-size"),
                )
                .child(
                    TextInput::new(&d.rate)
                        .label("Screensaver frames per second")
                        .placeholder("Display rate")
                        .width(Some(120.))
                        .on_edit(|s: &mut Settings| &mut s.screensaver_settings.rate)
                        .build(k)
                        .key("screensaver-rate"),
                ),
        )
        .child(
            row().child(
                Button::new("Save screensaver defaults")
                    .variant(ButtonVariant::Neutral)
                    .on_press(save)
                    .build(k)
                    .key("save-screensaver-defaults")
                    .press_on_return(),
            ),
        )
        .children((!d.notice.is_empty()).then(|| {
            caption(&d.notice)
                .key("screensaver-defaults-status")
                .live_region(LiveRegion::Polite)
        }))
}
