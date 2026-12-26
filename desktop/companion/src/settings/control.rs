// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::{
    control::{self, Command, Reply, Request},
    drop::LiveAction,
    wire::ClockState,
};
use papertoy_profile_store::{DropPreset, Engine, PaperToyContent};
use serde_json::{Value, json};

pub(super) fn seed(value: Option<u64>) -> u64 {
    use std::hash::{BuildHasher, RandomState};
    value.unwrap_or_else(|| RandomState::new().hash_one(Instant::now()))
}

impl Settings {
    pub(crate) fn control(&mut self, request: Request, reply: Reply) {
        if let Err(value) = self.control_inner(request, &reply) {
            let _ = reply.try_send(value);
        }
    }

    pub(super) fn control_inner(
        &mut self,
        Request { monitor, command }: Request,
        reply: &Reply,
    ) -> Result<(), Value> {
        let reject = |code, message| control::error(code, message);
        if let Some(name) = monitor.as_deref() {
            if !crate::wire::valid_output(name)
                || !(self.outputs.iter().any(|v| v == name)
                    || self.running_outputs.contains(name)
                    || self.monitor_profile(name).is_some())
            {
                return Err(reject(
                    "UnknownMonitor",
                    "No display or saved assignment matches this name.",
                ));
            }
        }
        if matches!(command, Command::Status) {
            let _ = reply.try_send(self.control_status(monitor.as_deref()));
            return Ok(());
        }
        let running = self.control_running(monitor.as_deref());
        let pausing =
            matches!(command, Command::Pause) || matches!(command, Command::TogglePause) && running;
        if !pausing {
            match self.quiet {
                Quiet::Unavailable => {
                    return Err(reject("QuietUnavailable", "Quiet mode is unavailable."));
                }
                Quiet::On => {
                    return Err(reject(
                        "QuietOn",
                        "Quiet mode is on. Turn it off in Settings before using hotkeys.",
                    ));
                }
                Quiet::Off if self.quiet_starting => {
                    return Err(reject("QuietOn", "Quiet mode is turning on."));
                }
                Quiet::Off => (),
            }
        }
        if !pausing && self.microphone_prompt.is_some() {
            return Err(control::mic());
        }
        if pausing && monitor.is_none() && self.save_stop.is_some() {
            // Like the tray, Pause can interrupt an in-flight save or start.
            // There is no separate controller job to acknowledge in this case.
            self.send(Action::Pause);
            let _ = reply.try_send(
                json!({"ok": true, "message": "Pause requested. Check status for completion."}),
            );
            return Ok(());
        }
        if self.playback_switch_disabled() || self.stop.load(std::sync::atomic::Ordering::Acquire) {
            return Err(reject(
                "Busy",
                "Wait for the current wallpaper operation to finish.",
            ));
        }
        let independent = self
            .saved_wallpaper
            .as_ref()
            .is_some_and(|p| matches!(p, WallpaperProfile::Independent { .. }));
        let target = if independent {
            monitor
                .clone()
                .or_else(|| self.running_outputs.first().cloned())
        } else {
            None
        };
        let drop_live = running
            && self
                .control_engine(target.as_deref().or(monitor.as_deref()))
                .is_some_and(|e| matches!(e, Engine::Drop { .. }));
        let missing_drop = || {
            reject(
                "PaperDropNotRunning",
                "No running PaperDrop wallpaper on this target.",
            )
        };
        let mut playlist_key = None;
        let action = match command {
            Command::Status => unreachable!(),
            Command::Pause | Command::TogglePause if pausing => Action::Pause,
            // Only the worker knows whether a running renderer has transient changes.
            Command::Resume | Command::TogglePause => Action::Resume,
            Command::Pause => unreachable!(),
            Command::Scene { name } => {
                if self.editor_blocks_scenes() {
                    return Err(reject(
                        "EditorDirty",
                        "Save or discard shader edits before recalling a scene.",
                    ));
                }
                let scene = self
                    .scenes
                    .entries()
                    .map(|(_, scene)| scene)
                    .find(|scene| scene.name == name)
                    .ok_or_else(|| {
                        reject("SceneNotFound", "No saved scene has that exact name.")
                    })?;
                if scene_microphone(&scene.wallpaper, monitor.as_deref()) {
                    return Err(control::mic());
                }
                Action::ApplyScene(scene.wallpaper.clone())
            }
            Command::Next | Command::Prev => {
                let backward = matches!(command, Command::Prev);
                if self.playlist().enabled
                    && self.playlist_next_enabled()
                    && running
                    && let Some((key, action, microphone)) =
                        self.playlist_pick(false, backward, monitor.as_deref())
                {
                    let microphone = if let Action::ApplyScene(scene) = &action {
                        scene_microphone(scene, monitor.as_deref())
                    } else {
                        microphone
                    };
                    if microphone {
                        return Err(control::mic());
                    }
                    playlist_key = Some(key);
                    Action::PlaylistNext(Box::new(action), false)
                } else if drop_live {
                    Action::DropLive(
                        target,
                        if backward {
                            LiveAction::Prev
                        } else {
                            LiveAction::Next
                        },
                    )
                } else {
                    return Err(reject(
                        "PlaylistUnavailable",
                        "No active playlist item or running PaperDrop wallpaper on this target.",
                    ));
                }
            }
            Command::ColorRoll { seed: value } if drop_live => {
                Action::DropLive(target, LiveAction::RandomizeColor(seed(value)))
            }
            Command::ColorUndo if drop_live => Action::DropLive(target, LiveAction::UndoColor),
            Command::Remash { seed: value } if drop_live => {
                Action::DropLive(target, LiveAction::Remash(seed(value)))
            }
            Command::Undo if drop_live => Action::DropLive(target, LiveAction::UndoPreset),
            Command::Knobs(mut knobs) => {
                if !running {
                    return Err(reject(
                        "NotRunning",
                        "No running wallpaper for performance controls.",
                    ));
                }
                knobs.retain(|knob, _| {
                    self.control_engine(target.as_deref().or(monitor.as_deref()))
                        .is_some_and(|engine| knob.accepts(engine))
                });
                if knobs.is_empty() {
                    return Ok(());
                }
                Action::PerformanceKnobs(target, knobs)
            }
            _ => return Err(missing_drop()),
        };
        let live = matches!(action, Action::DropLive(..));
        if action.is_apply_submission() {
            self.prepare_scene_apply();
        }
        let generation = self.generation;
        self.send(Action::Control(
            Box::new(action),
            monitor.clone(),
            reply.clone(),
        ));
        if self.generation == generation {
            return Err(reject("Busy", "Could not queue the wallpaper operation."));
        }
        if live {
            self.drop_live_job = Some(self.generation);
            self.drop_live_notice = "Waiting for PaperDrop…".into();
        }
        if monitor.is_none() && playlist_key.is_some() {
            self.playlist_cursor = playlist_key;
        }
        Ok(())
    }

    fn control_running(&self, monitor: Option<&str>) -> bool {
        let Some(monitor) = monitor else {
            return self.playback == Playback::Running;
        };
        self.running_outputs.contains(monitor)
            || (self.playback == Playback::Running
                && self
                    .saved_wallpaper
                    .as_ref()
                    .and_then(WallpaperProfile::single)
                    .is_some_and(|p| p.selected_output == DisplayTarget::All)
                && self.outputs.iter().any(|name| name == monitor))
    }

    fn control_engine(&self, monitor: Option<&str>) -> Option<&Engine> {
        match self.saved_wallpaper.as_ref()? {
            WallpaperProfile::Independent { assignments, .. } => {
                Some(&assignments.get(monitor?)?.engine)
            }
            profile => {
                let p = profile.single()?;
                (p.selected_output == DisplayTarget::All
                    || monitor
                        .is_none_or(|key| p.selected_output == DisplayTarget::Named(key.into())))
                .then_some(&p.engine)
            }
        }
    }

    fn control_status(&self, monitor: Option<&str>) -> Value {
        let saved = self.saved_wallpaper.as_ref();
        let mut names: std::collections::BTreeSet<&str> =
            self.outputs.iter().map(String::as_str).collect();
        if let Some(WallpaperProfile::Independent { assignments, .. }) = saved {
            names.extend(assignments.keys().map(String::as_str));
        }
        if let Some(p) = saved.and_then(WallpaperProfile::single)
            && let DisplayTarget::Named(key) = &p.selected_output
        {
            names.insert(key);
        }
        if let Some(name) = monitor {
            names = [name].into_iter().collect();
        }
        let monitors: BTreeMap<_, _> = names.into_iter().map(|name| {
            let engine = self.control_engine(Some(name));
            let scene = self.scenes.entries().map(|(_, scene)| scene).find(|scene| {
                let matches = saved.is_some_and(|saved| monitor_scene_matches(&scene.wallpaper, saved, name));
                matches && engine.is_some()
            }).map(|s| &s.name);
            let clock = self.clock_status.iter().find(|(target, _, _)| *target == DisplayTarget::All || target == &DisplayTarget::Named(name.into()));
            let beat_clock = clock.map(|(_, port, state)| match state {
                ClockState::Locked { bpm_centi, playing } => json!({"state":"locked", "locked":true, "port":port, "bpm_centi":bpm_centi, "playing":playing}),
                state => json!({"state":format!("{state:?}").to_ascii_lowercase(), "locked":false, "port":port}),
            }).unwrap_or_else(|| json!({"state":"off", "locked":false}));
            let running = self.control_running(Some(name));
            let (kind, preset, shader) = engine_info(engine);
            (name, json!({"running":running, "paused":!running && engine.is_some(), "engine":kind, "preset":preset, "shader":shader, "scene":scene, "beat_clock":beat_clock}))
        }).collect();
        json!({"ok":true, "running":self.control_running(monitor), "paused": if monitor.is_some() { !self.control_running(monitor) && self.control_engine(monitor).is_some() } else { self.playback == Playback::Paused }, "ready":!self.playback_switch_disabled(), "playback":format!("{:?}",self.playback).to_ascii_lowercase(), "quiet":format!("{:?}", self.quiet).to_ascii_lowercase(), "monitors":monitors, "performance_status": self.performance.notice()})
    }
}

pub(super) fn monitor_scene_matches(
    scene: &WallpaperProfile,
    current: &WallpaperProfile,
    monitor: &str,
) -> bool {
    fn settings<'a>(
        p: &'a WallpaperProfile,
        monitor: &str,
    ) -> Option<(&'a Engine, RenderPreferences, RenderPreferences)> {
        match p {
            WallpaperProfile::Independent {
                assignments,
                overrides,
            } => {
                let a = assignments.get(monitor)?;
                Some((
                    &a.engine,
                    a.render,
                    overrides.get(monitor).copied().unwrap_or_default(),
                ))
            }
            _ => {
                let p = p.single()?;
                if matches!(&p.selected_output, DisplayTarget::Named(key) if key != monitor) {
                    return None;
                }
                Some((
                    &p.engine,
                    p.render,
                    p.overrides.get(monitor).copied().unwrap_or_default(),
                ))
            }
        }
    }
    settings(current, monitor).is_some_and(|actual| settings(scene, monitor) == Some(actual))
}

fn scene_microphone(profile: &WallpaperProfile, monitor: Option<&str>) -> bool {
    match (profile, monitor) {
        (WallpaperProfile::Independent { assignments, .. }, Some(key)) => assignments
            .get(key)
            .is_some_and(|a| a.engine.audio_mode().uses_microphone()),
        _ => playlist_microphone(profile),
    }
}

fn engine_info(engine: Option<&Engine>) -> (Option<&'static str>, Value, Option<&str>) {
    match engine {
        Some(Engine::PaperToy { content, .. }) => (
            Some("papertoy"),
            Value::Null,
            Some(match content {
                PaperToyContent::Glsl { shader_path, .. } => shader_path,
                PaperToyContent::Bundle { origin, .. } => origin,
            }),
        ),
        Some(Engine::Drop { settings }) => (
            Some("paperdrop"),
            match &settings.preset {
                DropPreset::Bundled {} => json!("Bundled"),
                DropPreset::BundledPreset { name } => json!(name),
                DropPreset::Directory { path }
                | DropPreset::File { path }
                | DropPreset::Milk2 { path, .. } => json!(path),
                DropPreset::Mashup { seed, .. } => json!(format!("Mashup {seed}")),
                DropPreset::MashupSlots { .. } => json!("Mashup DNA Mixer"),
            },
            None,
        ),
        Some(Engine::PaperX { settings }) => (Some("paperx"), json!(settings.hack), None),
        Some(Engine::Pipes { theme, .. }) => (Some("paperpipes"), json!(theme), None),
        None => (None, Value::Null, None),
    }
}
