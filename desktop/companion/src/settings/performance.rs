// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::{
    control::{Command, Request},
    performance::{self as bridge, AutoScene, Config, Done, Event, Music, Plan},
    preference_store::{PreferenceStore, Preferences},
    wire::ClockState,
};
use rune_kit::{Select, SelectAppearance};
use std::sync::atomic::{AtomicU16, Ordering};

#[derive(Default)]
pub(crate) struct Performance {
    store: PreferenceStore<Config>,
    plans: Option<Sender<Plan>>,
    reservation: Arc<AtomicU16>,
    last_plan: Option<Config>,
    generation: u64,
    port: rune::TextEdit,
    cooldown: rune::TextEdit,
    auto: AutoScene,
    devices: Vec<String>,
    menu: Option<Menu>,
    notice: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Midi,
    Playing,
    Idle,
}

impl Performance {
    pub fn load(dir: &Path, plans: Sender<Plan>, reservation: Arc<AtomicU16>) -> Self {
        let store = PreferenceStore::<Config>::load(dir);
        Self {
            port: rune::TextEdit::new(store.prefs.osc_port.to_string()),
            cooldown: rune::TextEdit::new(store.prefs.auto_scene_cooldown_secs.to_string()),
            store,
            plans: Some(plans),
            reservation,
            ..Default::default()
        }
    }

    pub fn notice(&self) -> &str {
        &self.notice
    }
}

impl Settings {
    pub(super) fn sync_performance(&mut self, discover: bool) {
        let perf = &mut self.performance;
        let Some(plans) = &perf.plans else {
            return;
        };
        let mut config = perf.store.prefs.clone();
        if config.osc_enabled
            && self
                .saved_wallpaper
                .as_ref()
                .is_some_and(|wallpaper| bridge::port_conflicts(config.osc_port, wallpaper))
        {
            perf.notice = bridge::PORT_CONFLICT.into();
            config.osc_enabled = false;
        }
        if discover || perf.last_plan.as_ref() != Some(&config) {
            perf.reservation.store(
                if config.osc_enabled {
                    config.osc_port
                } else {
                    0
                },
                Ordering::Release,
            );
            perf.last_plan = Some(config.clone());
            perf.generation = perf.generation.wrapping_add(1);
            let _ = plans.send(Plan {
                config,
                discover,
                generation: perf.generation,
            });
        }
    }

    fn save_performance(&mut self, edit: impl FnOnce(&mut Config)) {
        if self.playback_switch_disabled() {
            return;
        }
        let perf = &mut self.performance;
        let mut next = perf.store.prefs.clone();
        edit(&mut next);
        if let Err(e) = next.validate() {
            perf.notice = e.to_string();
            return;
        }
        if next.osc_enabled
            && self
                .saved_wallpaper
                .as_ref()
                .is_some_and(|wallpaper| bridge::port_conflicts(next.osc_port, wallpaper))
        {
            perf.notice = bridge::PORT_CONFLICT.into();
            return;
        }
        if (
            &next.auto_scene_active,
            &next.auto_scene_idle,
            next.auto_scene_cooldown_secs,
        ) != (
            &perf.store.prefs.auto_scene_active,
            &perf.store.prefs.auto_scene_idle,
            perf.store.prefs.auto_scene_cooldown_secs,
        ) {
            perf.auto = AutoScene::default();
        }
        let refresh = next.osc_enabled && next == perf.store.prefs;
        match perf.store.save(|prefs| *prefs = next) {
            Ok(()) => perf.notice = "Performance settings saved.".into(),
            Err(e) => {
                perf.notice = e;
                return;
            }
        }
        self.sync_performance(refresh);
    }

    pub(crate) fn performance_notice(
        &mut self,
        devices: Option<Vec<String>>,
        notice: String,
    ) -> bool {
        let changed = devices
            .as_ref()
            .is_some_and(|found| found != &self.performance.devices)
            || (!notice.is_empty() && notice != self.performance.notice);
        if let Some(devices) = devices {
            self.performance.devices = devices;
        }
        if !notice.is_empty() {
            self.performance.notice = notice;
        }
        changed
    }

    pub(crate) fn performance_event(&mut self, generation: u64, event: Event, done: Done) -> bool {
        if self.performance.generation != generation {
            return false;
        }
        let before = self.generation;
        let config = &self.performance.store.prefs;
        match event {
            Event::Auto => {
                if !config.auto_enabled() {
                    return false;
                }
                if self.quiet.blocks_playback() || self.quiet_starting {
                    self.performance.auto.suspend();
                    return self.performance_notice(
                        None,
                        format!("Auto-Scene is suspended. {}", self.quiet.status()),
                    );
                }
                if self.playback_switch_disabled() || self.scenes.is_loading() {
                    return false;
                }
                let music = self.performance_music();
                let perf = &mut self.performance;
                let Some(state) = perf.auto.next(&perf.store.prefs, music, Instant::now()) else {
                    return false;
                };
                let name = match state {
                    Music::Playing => &perf.store.prefs.auto_scene_active,
                    Music::Stopped => &perf.store.prefs.auto_scene_idle,
                    Music::Unknown => unreachable!(),
                };
                let scene = name.clone();
                // Attempt each transition once, including consent refusals. A
                // fresh playback transition can try again, but never auto-confirm.
                perf.auto.mark(state);
                if let Some(name) = scene {
                    self.dispatch_performance(Command::Scene { name }, done);
                }
            }
            Event::Knobs(knobs) if config.osc_enabled || config.midi_enabled => {
                self.dispatch_performance(Command::Knobs(knobs), done);
            }
            Event::Pad(command) if config.osc_enabled || config.midi_enabled => {
                self.dispatch_performance(command, done);
            }
            _ => (),
        }
        self.generation != before
    }

    fn performance_music(&self) -> Music {
        if self.playback != Playback::Running {
            return Music::Unknown;
        }
        if self
            .clock_status
            .iter()
            .any(|(_, _, state)| matches!(state, ClockState::Locked { playing: true, .. }))
        {
            Music::Playing
        } else if !self.clock_status.is_empty()
            && self.clock_status.iter().all(|(_, _, state)| {
                matches!(
                    state,
                    ClockState::Locked { playing: false, .. } | ClockState::Expired
                )
            })
        {
            Music::Stopped
        } else {
            Music::Unknown
        }
    }

    fn dispatch_performance(&mut self, command: Command, done: Done) {
        self.control(
            Request {
                monitor: None,
                command,
            },
            done,
        );
    }
}

fn save_port(s: &mut Settings, toggle: bool) {
    let Ok(port) = s.performance.port.text.trim().parse() else {
        s.performance.notice = "OSC port must be from 1024 to 65535.".into();
        return;
    };
    s.save_performance(move |cfg| {
        cfg.osc_port = port;
        if toggle {
            cfg.osc_enabled = !cfg.osc_enabled;
        }
    });
}

fn picker(
    s: &Settings,
    k: &Kit,
    layer: &mut Vec<El>,
    menu: Menu,
    label: &str,
    current: Option<&str>,
    options: &[&str],
) -> El {
    let key = match menu {
        Menu::Midi => "performance-device",
        Menu::Playing => "performance-playing",
        Menu::Idle => "performance-idle",
    };
    Select::new(key, options)
        .label(label)
        .placeholder(label)
        .current(current)
        .appearance(SelectAppearance::Field)
        .fill()
        .disabled(options.is_empty() || s.playback_switch_disabled())
        .open(s.performance.menu == Some(menu))
        .on_toggle(move |s: &mut Settings| {
            s.performance.menu = (s.performance.menu != Some(menu)).then_some(menu)
        })
        .on_close(|s: &mut Settings| s.performance.menu = None)
        .on_choose(move |s: &mut Settings, value, _| {
            s.performance.menu = None;
            s.save_performance(|cfg| match menu {
                Menu::Midi => cfg.midi_device = Some(value.into()),
                Menu::Playing => cfg.auto_scene_active = Some(value.into()),
                Menu::Idle => cfg.auto_scene_idle = Some(value.into()),
            });
        })
        .build(k, layer)
}

pub(super) fn view(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> El {
    let p = &s.performance;
    let c = &p.store.prefs;
    let busy = s.playback_switch_disabled() || p.store.error().is_some();
    let devices: Vec<_> = p.devices.iter().map(String::as_str).collect();
    let names: Vec<_> = s
        .scenes
        .entries()
        .map(|(_, scene)| scene.name.as_str())
        .collect();
    let field = |label: &str,
                 key: &str,
                 draft: &rune::TextEdit,
                 access: fn(&mut Settings) -> &mut rune::TextEdit| {
        col().gap(space::S1).w(125.).child(caption(k, label)).child(
            TextInput::new(draft)
                .label(label)
                .on_edit(access)
                .build(k)
                .key(key.to_owned()),
        )
    };
    let action = |label: &str, f: fn(&mut Settings)| {
        Button::new(label)
            .disabled(busy)
            .on_press(f)
            .build(k)
            .press_on_return()
    };
    section_card(k, "Performance Bridge")
        .child(caption(k, "Opt in to OSC on 127.0.0.1 or Linux RawMIDI. Any local process can send OSC. Live changes do not edit your Saved Scenes."))
        .child(row().flex_wrap().gap(space::S2)
            .child(field("OSC port", "performance-port", &p.port, |s| &mut s.performance.port))
            .child(action(if c.osc_enabled { "Disable OSC" } else { "Enable OSC" }, |s| {
                if s.performance.store.prefs.osc_enabled { s.save_performance(|cfg| cfg.osc_enabled = false); }
                else { save_port(s, true); }
            }).key("performance-osc-toggle"))
            .children(c.osc_enabled.then(|| action("Save OSC Port", |s| save_port(s, false)))))
        .child(row().flex_wrap().gap(space::S2)
            .child(action(if c.midi_enabled { "Disable RawMIDI" } else { "Enable RawMIDI Discovery" }, |s| s.save_performance(|cfg| {
                cfg.midi_enabled = !cfg.midi_enabled;
                if !cfg.midi_enabled { cfg.midi_device = None; }
            })).key("performance-midi-toggle"))
            .children(c.midi_enabled.then(|| action("Refresh MIDI Devices", |s| s.sync_performance(true)))))
        .children(c.midi_enabled.then(|| picker(s, k, layer, Menu::Midi, "Choose a RawMIDI device", c.midi_device.as_deref(), &devices)))
        .child(caption(k, "MIDI CC 20–23: Drop weight, bloom, speed, kaleido. CC 24–26: PaperX pulse, glow, vignette. CC 27–28: Pipes pulse, speed."))
        .child(caption(k, "MIDI Notes 36–44: Next, Prev, Toggle Pause, Color Roll, Color Undo, Remash, Undo, Pause, Resume."))
        .child(section_card(k, "Auto-Scene Rules")
            .child(caption(k, "Choose a Saved Scene to opt in. Uses PaperToy beat-clock telemetry. Use clock-enabled PaperToy scenes to keep detecting playback after a recall. Quiet mode suspends rules; rules never authorize microphone capture."))
            .child(row().gap(space::S2)
                .child(picker(s, k, layer, Menu::Playing, "Music / Beat-Clock Active Scene", c.auto_scene_active.as_deref(), &names))
                .children(c.auto_scene_active.is_some().then(|| action("Clear Active Scene", |s| s.save_performance(|cfg| cfg.auto_scene_active = None)))))
            .child(row().gap(space::S2)
                .child(picker(s, k, layer, Menu::Idle, "Idle / Calm Scene", c.auto_scene_idle.as_deref(), &names))
                .children(c.auto_scene_idle.is_some().then(|| action("Clear Idle Scene", |s| s.save_performance(|cfg| cfg.auto_scene_idle = None)))))
            .child(row().gap(space::S2)
                .child(field("Cooldown (seconds)", "performance-cooldown", &p.cooldown, |s| &mut s.performance.cooldown))
                .child(action("Save Cooldown", |s| {
                    match s.performance.cooldown.text.trim().parse() {
                        Ok(seconds) => s.save_performance(|cfg| cfg.auto_scene_cooldown_secs = seconds),
                        Err(_) => s.performance.notice = "Auto-Scene cooldown must be from 2 to 300 seconds.".into(),
                    }
                }))))
        .child(caption(k, p.store.error().unwrap_or_else(|| p.notice())).live_region(LiveRegion::Polite))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_scene_cannot_queue_a_mic_scene_or_wake_during_quiet() {
        let (worker, jobs) = std::sync::mpsc::sync_channel(1);
        let mut s = Settings {
            generation: 1,
            worker: Some(worker),
            playback: Playback::Running,
            ..Default::default()
        };
        s.clock_status.push((
            DisplayTarget::All,
            41920,
            ClockState::Locked {
                bpm_centi: 12000,
                playing: true,
            },
        ));
        let silent = crate::drop::fixture();
        s.scenes
            .insert("Silent", silent.clone().into(), |_| Ok(()))
            .unwrap();
        let mut mic = silent;
        let Engine::Drop { settings } = &mut mic.engine else {
            unreachable!()
        };
        settings.audio = AudioMode::Microphone;
        s.scenes.insert("Mic", mic.into(), |_| Ok(())).unwrap();
        let tick = |s: &mut Settings| {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            s.performance_event(0, Event::Auto, tx);
            rx.try_recv()
        };
        s.performance.store.prefs.auto_scene_active = Some("Silent".into());
        for mode in [Quiet::On, Quiet::Unavailable] {
            s.quiet = mode;
            assert!(tick(&mut s).is_err());
            assert!(s.performance.notice().contains("Auto-Scene is suspended"));
            assert!(jobs.try_recv().is_err());
        }
        s.quiet = Quiet::Off;
        s.performance.store.prefs.auto_scene_active = Some("Mic".into());
        assert_eq!(tick(&mut s).unwrap()["error"]["code"], crate::control::MIC);
        assert!(tick(&mut s).is_err());
        assert!(jobs.try_recv().is_err());
        assert!(s.microphone_prompt.is_none());

        s.performance.auto = Default::default();
        s.performance.store.prefs.auto_scene_active = Some("Silent".into());
        assert!(tick(&mut s).is_err());
        let Job(_, Action::Control(action, None, _), _) = jobs.try_recv().unwrap() else {
            panic!("Expected a policy-gated scene request");
        };
        assert!(matches!(*action, Action::ApplyScene(_)));
    }
}
