//! The screensaver's own defaults, independent of wallpaper Apply.
use crate::{
    controller::Quiet,
    displays::quality_selector,
    render_preferences::{Mode, Policy, Quality},
    screensaver::ScreensaverState,
    settings::Settings,
};
use rune::{El, LiveRegion, TextEdit, col, row, text, tok::space};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};

pub struct Draft {
    open: bool,
    policy: Policy,
    quality: Quality,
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
            quality: Quality::loaded(mode.defaults),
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
            defaults: self
                .quality
                .resolve(size, (!rate.is_empty()).then_some(rate))?,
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
        }))
        .children((!s.manual_screensaver_notice.is_empty()).then(|| {
            caption(&s.manual_screensaver_notice)
                .key("manual-screensaver-notice")
                .live_region(LiveRegion::Polite)
        }))
        .child(
            row()
                .flex_wrap()
                .gap(space::S2)
                .child(
                    Button::new(s.screensaver_enabled.toggle_label())
                        .variant(ButtonVariant::Neutral)
                        .disabled(s.playback_switch_disabled())
                        .on_press(Settings::toggle_screensaver_enabled)
                        .build(k)
                        .key("screensaver-toggle")
                        .press_on_return(),
                )
                .child(
                    Button::new("Start screensaver now")
                        .variant(ButtonVariant::Neutral)
                        .disabled(s.quiet.blocks_playback())
                        .on_press(Settings::start_screensaver_now)
                        .build(k)
                        .key("screensaver-now")
                        .press_on_return(),
                ),
        );
    if !d.open {
        return section;
    }
    section
        .child(caption(
            "Used the next time the screensaver starts. Presets save a percentage of each display's native size. Blank FPS uses the display rate.",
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
        .child(quality_selector(k,"screensaver-quality","Native",d.quality,&d.size.text,s.reference_display(),|s,q| {
            s.screensaver_settings.quality = q;
            s.screensaver_settings.notice.clear();
        }))
        .child(
            row()
                .flex_wrap()
                .gap(8.)
                .children((d.quality == Quality::Custom).then(||
                    TextInput::new(&d.size)
                        .label("Screensaver width x height")
                        .placeholder("1280x720")
                        .width(Some(130.))
                        .on_edit(|s: &mut Settings| &mut s.screensaver_settings.size)
                        .build(k)
                        .key("screensaver-size")
                ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_preferences::Store;

    #[test]
    fn presets_save_without_geometry_and_leave_policy_and_fps_independent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("private");
        let mut s = Settings {
            render_preferences: Store::load(&dir),
            outputs: vec!["DP-2".into(), "DP-1".into()],
            output_sizes: [("DP-1".into(), [1920, 1080]), ("DP-2".into(), [2560, 1440])].into(),
            ..Default::default()
        };
        s.screensaver_settings.quality = Quality::Balanced;
        s.screensaver_settings.policy = Policy::Override;
        assert_eq!(
            s.render_preferences.screensaver(),
            Mode::SCREENSAVER_DEFAULT
        );
        save(&mut s);
        let saved = Store::load(&dir).screensaver();
        assert_eq!(saved.policy, Policy::Override);
        assert_eq!(saved.defaults.resolution, None);
        assert_eq!(saved.defaults.render_scale_percent, Some(75));
        assert_eq!(saved.defaults.fps_cap, Some(30));
        assert_eq!(Draft::from(saved).quality, Quality::Balanced);
        s.output_sizes.clear();
        s.screensaver_settings.rate = TextEdit::new("");
        save(&mut s);
        let uncapped = Store::load(&dir).screensaver();
        assert_eq!(uncapped.defaults.render_scale_percent, Some(75));
        assert_eq!(uncapped.defaults.fps_cap, None);
        s.screensaver_settings.quality = Quality::Native;
        save(&mut s);
        assert_eq!(Store::load(&dir).screensaver().defaults, Default::default());
        assert_eq!(s.render_preferences.wallpaper(), None);
    }
}
