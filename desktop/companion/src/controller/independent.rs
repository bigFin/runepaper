//! The controller owns these children on the same worker as shared playback.
use super::*;
use std::sync::Mutex;
use store::{Assignment, Engine};

#[derive(Clone, Default)]
pub struct Topology(Arc<Mutex<TopologyState>>);

#[derive(Default)]
struct TopologyState {
    connected: Option<BTreeSet<String>>,
    removed: BTreeSet<String>,
}

impl Topology {
    pub fn publish(&self, names: impl IntoIterator<Item = String>) {
        let mut current = self.0.lock().unwrap();
        let names = names.into_iter().collect();
        if let Some(previous) = current.connected.replace(names) {
            let removed: Vec<_> = previous
                .difference(current.connected.as_ref().unwrap())
                .cloned()
                .collect();
            current.removed.extend(removed);
        }
    }

    fn snapshot(&self) -> Option<BTreeSet<String>> {
        self.0.lock().unwrap().connected.clone()
    }

    fn observe(&self) -> (Option<BTreeSet<String>>, BTreeSet<String>) {
        let mut state = self.0.lock().unwrap();
        (state.connected.clone(), std::mem::take(&mut state.removed))
    }
}

pub(super) struct Slot {
    pub renderer: OwnedRenderer,
    // The confirmed launch intent, never a snapshot of performance knobs.
    pub applied: ConfirmedProfile,
    pub generation: u64,
    pub performance: PerformanceState,
}

#[derive(Default)]
pub(super) enum PerformanceState {
    #[default]
    Confirmed,
    Tuned(Box<ConfirmedProfile>),
    Uncertain,
}

impl Slot {
    pub(super) fn keeps_confirmed(&self, profile: &ConfirmedProfile) -> bool {
        self.applied == *profile
            && matches!(self.performance, PerformanceState::Confirmed)
            && !matches!(&self.renderer, OwnedRenderer::Drop(r) if r.is_transient())
    }

    pub(super) fn can_update_native(&self, profile: &ConfirmedProfile) -> bool {
        if !matches!(self.performance, PerformanceState::Confirmed) {
            return false;
        }
        match &self.renderer {
            OwnedRenderer::Drop(r) => r.can_update(&self.applied, profile),
            OwnedRenderer::Pipes(r) => r.can_update(&self.applied, profile),
            OwnedRenderer::PaperX(r) => r.can_update(&self.applied, profile),
            _ => false,
        }
    }

    pub(super) fn performance_profile(&self) -> Result<&ConfirmedProfile, String> {
        match &self.performance {
            PerformanceState::Confirmed => Ok(&self.applied),
            PerformanceState::Tuned(profile) => Ok(profile),
            PerformanceState::Uncertain => Err(
                "Live settings are unconfirmed. Resume or Apply to restore saved playback.".into(),
            ),
        }
    }

    pub(super) fn update_performance(
        &mut self,
        next: ConfirmedProfile,
        guard: impl FnMut() -> io::Result<()>,
    ) -> Result<(), String> {
        let previous = self.performance_profile()?.clone();
        let supported = match &self.renderer {
            OwnedRenderer::Pipes(r) => r.can_update(&previous, &next),
            OwnedRenderer::PaperX(r) => r.can_update(&previous, &next),
            _ => false,
        };
        if !supported {
            return Err("This wallpaper does not support live performance controls.".into());
        }
        match Self::update_native(&mut self.renderer, &previous, &next, guard) {
            Ok(()) => {
                self.performance = if self.applied == next {
                    PerformanceState::Confirmed
                } else {
                    PerformanceState::Tuned(Box::new(next))
                };
                Ok(())
            }
            Err(error) => {
                // A correlated rejection is definitive. A missing ACK, an
                // interrupted write, or a broken pipe cannot prove no change.
                if crate::native::rejection_reason(&error).is_none() {
                    self.performance = PerformanceState::Uncertain;
                }
                Err(error.to_string())
            }
        }
    }
    pub(super) fn update_native(
        renderer: &mut OwnedRenderer,
        previous: &ConfirmedProfile,
        next: &ConfirmedProfile,
        guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        match renderer {
            OwnedRenderer::Drop(r) => r.update(previous, next, guard),
            OwnedRenderer::Pipes(r) => r.update(previous, next, guard),
            OwnedRenderer::PaperX(r) => r.update(previous, next, guard),
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

#[derive(Clone)]
pub(super) struct Change {
    wallpaper: WallpaperProfile,
    authorized_only: bool,
    restore_only: Option<String>,
    // An explicit Apply may start its named target even when the saved
    // settings are identical. A metadata edit such as Remove never does.
    target: Option<String>,
}

impl Change {
    pub(super) fn wallpaper(&self) -> &WallpaperProfile {
        &self.wallpaper
    }
    pub(super) fn uses_microphone(&self) -> bool {
        super::playlist_microphone(&self.wallpaper)
    }
}

struct Prepared {
    startup: Option<wire::PreparedStart>,
    profile: ConfirmedProfile,
    payload: Option<Vec<u8>>,
    plan: ApplyPlan,
}

impl Controller {
    pub(super) fn pause_connector(&mut self, key: &str) -> Result<String, String> {
        if self.remove_slot(key).is_none() {
            return Err("No independent wallpaper is running on this monitor.".into());
        }
        self.authorized_connectors.remove(key);
        self.disconnected.remove(key);
        self.pending_reconnect.remove(key);
        self.paused = !self.active.is_running();
        Ok(format!("Paused wallpaper on {key}."))
    }

    pub(super) fn resume_connector(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        wallpaper: WallpaperProfile,
        key: &str,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        let WallpaperProfile::Independent { assignments, .. } = &wallpaper else {
            unreachable!()
        };
        let assignment = assignments
            .get(key)
            .ok_or("No saved assignment for this monitor.")?;
        let profile = assignment.launch(key);
        if self.keeps_connector(key, &profile) {
            return Ok("Wallpaper is already running.".into());
        }
        if assignment.engine.audio_mode().uses_microphone() {
            return Err(crate::control::MIC_MESSAGE.into());
        }
        let mut candidate = self.independent_candidate(wallpaper, true, None)?;
        candidate.profile = profile;
        candidate.independent.as_mut().unwrap().restore_only = Some(key.into());
        self.submit(gate, id, Submission::Request(candidate), emit)
    }

    pub(super) fn keeps_connector(&self, key: &str, profile: &ConfirmedProfile) -> bool {
        self.active
            .named()
            .any(|(name, slot)| name == key && slot.keeps_confirmed(profile))
    }

    pub(super) fn prepare_connector_scene(
        &self,
        id: u64,
        wallpaper: &WallpaperProfile,
        key: &str,
    ) -> Result<Candidate, String> {
        if self.recovery {
            return Err("Profile needs recovery. Inspect the file, then Retry.".into());
        }
        if self
            .active
            .shared()
            .is_some_and(|renderer| renderer.output() == &DisplayTarget::All)
        {
            return Err("Pause shared wallpaper or use independent assignments before recalling a scene on one monitor.".into());
        }
        let mut profile = match wallpaper {
            WallpaperProfile::Independent { assignments, .. } => assignments
                .get(key)
                .ok_or("Scene has no assignment for this monitor.")?
                .launch(key),
            _ => wallpaper.single().unwrap().clone(),
        };
        profile.selected_output = DisplayTarget::Named(key.into());
        let overrides = match wallpaper {
            WallpaperProfile::Independent { overrides, .. } => overrides,
            _ => &wallpaper.single().unwrap().overrides,
        };
        profile.overrides = overrides
            .get(key)
            .map(|value| BTreeMap::from([(key.into(), *value)]))
            .unwrap_or_default();
        self.apply_connector_candidate(profile, id, true)
    }

    pub(super) fn remove_slot(&mut self, key: &str) -> Option<ConfirmedProfile> {
        let mut slot = self.active.named_mut()?.remove(key)?;
        if let Some(renderer) = slot.renderer.papertoy_mut()
            && let Some(id) = renderer.meter_identity()
        {
            self.meter.retire(id);
            if self.meter_enabled.take().is_some() {
                renderer.disable_meter_on_close();
            }
            self.next_meter_sample = Instant::now();
        }
        drop(slot.renderer);
        Some(slot.applied)
    }

    pub(super) fn meter_loss(&mut self, why: &str) -> String {
        let key = self.active.named().find_map(|(key, slot)| {
            slot.renderer
                .papertoy()?
                .meter_identity()
                .map(|_| key.clone())
        });
        if let Some(key) = key {
            self.remove_slot(&key);
            return format!("Renderer stopped on {key}: {why}.");
        }
        if why == "Output lost" {
            self.output_lost()
        } else {
            self.lost(why)
        }
    }

    fn editable_assignments(&self) -> (BTreeMap<String, Assignment>, OutputOverrides) {
        match self.saved.as_ref().map(|s| &s.profile) {
            Some(WallpaperProfile::Independent {
                assignments,
                overrides,
            }) => (assignments.clone(), overrides.clone()),
            Some(WallpaperProfile::LegacyNamed(profile)) => {
                let DisplayTarget::Named(key) = &profile.selected_output else {
                    unreachable!()
                };
                (
                    BTreeMap::from([(
                        key.clone(),
                        Assignment {
                            render: profile.render,
                            engine: profile.engine.clone(),
                        },
                    )]),
                    profile.overrides.clone(),
                )
            }
            Some(WallpaperProfile::Shared(profile)) => (BTreeMap::new(), profile.overrides.clone()),
            None => Default::default(),
        }
    }

    pub(super) fn apply_candidate(
        &self,
        profile: ConfirmedProfile,
        per_monitor: bool,
        id: u64,
    ) -> Result<Candidate, String> {
        if !per_monitor {
            if self.saved.as_ref().is_some_and(SavedProfile::is_v3)
                && profile.selected_output != DisplayTarget::All
            {
                return Err(
                    "Select an independent monitor or All Displays before applying.".into(),
                );
            }
            return Ok(Candidate {
                profile,
                independent: None,
                expected: self.saved.clone(),
                restore: false,
                initialize_draft: false,
                apply_id: Some(id),
                scene: false,
            });
        }
        self.apply_connector_candidate(profile, id, false)
    }

    fn apply_connector_candidate(
        &self,
        profile: ConfirmedProfile,
        id: u64,
        replace_override: bool,
    ) -> Result<Candidate, String> {
        let DisplayTarget::Named(key) = &profile.selected_output else {
            return Err("Choose a monitor first.".into());
        };
        let (mut assignments, mut overrides) = self.editable_assignments();
        if replace_override {
            // Named Scene recall owns just this connector's override, including absence.
            overrides.remove(key);
        }
        overrides.extend(profile.overrides.clone());
        if profile.engine.audio_mode() != AudioMode::Off {
            for (other, a) in &mut assignments {
                if other != key {
                    a.engine.disable_audio();
                }
            }
        }
        assignments.insert(
            key.clone(),
            Assignment {
                render: profile.render,
                engine: profile.engine.clone(),
            },
        );
        let mut candidate = self.independent_candidate(
            WallpaperProfile::Independent {
                assignments,
                overrides,
            },
            false,
            Some(id),
        )?;
        candidate.independent.as_mut().unwrap().target = Some(key.clone());
        candidate.profile = profile;
        Ok(candidate)
    }

    pub(super) fn independent_candidate(
        &self,
        wallpaper: WallpaperProfile,
        restore: bool,
        apply_id: Option<u64>,
    ) -> Result<Candidate, String> {
        wallpaper.validate()?;
        let WallpaperProfile::Independent { assignments, .. } = &wallpaper else {
            return Err("Expected independent wallpaper assignments.".into());
        };
        let (key, assignment) = assignments
            .iter()
            .find(|(_, a)| a.engine.audio_mode().uses_microphone())
            .or_else(|| assignments.first_key_value())
            .ok_or("No wallpaper assignments.")?;
        Ok(Candidate {
            profile: assignment.launch(key),
            independent: Some(Change {
                wallpaper,
                authorized_only: false,
                restore_only: None,
                target: None,
            }),
            expected: self.saved.clone(),
            restore,
            initialize_draft: false,
            apply_id,
            scene: false,
        })
    }

    pub(super) fn restore_authorized_independent(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        wallpaper: WallpaperProfile,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        let mut candidate = self.independent_candidate(wallpaper, true, None)?;
        candidate.independent.as_mut().unwrap().authorized_only = true;
        self.submit(gate, id, Submission::Request(candidate), emit)
    }

    pub(super) fn edit_assignments(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        action: Action,
        emit: &mut dyn FnMut(Report),
    ) -> Result<String, String> {
        if self.recovery {
            return Err("Profile needs recovery. Inspect the file, then Retry.".into());
        }
        let (mut assignments, overrides) = self.editable_assignments();
        match action {
            Action::RemoveAssignment(output) => {
                if assignments.len() <= 1 {
                    return Err("Use Pause to stop the last wallpaper assignment.".into());
                }
                assignments
                    .remove(&output)
                    .ok_or("This monitor has no assignment.")?;
            }
            Action::MoveAudio(output) => {
                let owner = assignments
                    .iter_mut()
                    .find(|(key, a)| **key != output && a.engine.audio_mode() != AudioMode::Off)
                    .map(|(_, a)| &mut a.engine)
                    .ok_or("No other monitor owns audio.")?;
                let audio = match owner {
                    Engine::PaperToy { audio, .. } => audio.clone(),
                    Engine::Drop { settings } => store::AudioSettings {
                        mode: settings.audio,
                        audio_app: settings.audio_app.clone(),
                        ..Default::default()
                    },
                    Engine::Pipes {
                        audio, audio_app, ..
                    } => store::AudioSettings {
                        mode: *audio,
                        audio_app: audio_app.clone(),
                        ..Default::default()
                    },
                    Engine::PaperX { settings } => store::AudioSettings {
                        mode: settings.audio_mode,
                        audio_app: settings.audio_app.clone(),
                        ..Default::default()
                    },
                };
                owner.disable_audio();
                match &mut assignments
                    .get_mut(&output)
                    .ok_or("Assign a wallpaper to this monitor first.")?
                    .engine
                {
                    Engine::PaperToy {
                        audio: target,
                        content,
                        ..
                    } => {
                        let keep_clock = target.beat_clock;
                        *target = audio;
                        target.beat_clock = keep_clock;
                        if matches!(content, store::PaperToyContent::Bundle { .. }) {
                            target.controls.bind_audio_channel0 = false;
                        }
                    }
                    Engine::Drop { settings } => {
                        settings.audio = audio.mode;
                        settings.audio_app = audio.audio_app;
                    }
                    Engine::Pipes {
                        audio: target,
                        audio_app,
                        ..
                    } => {
                        *target = audio.mode;
                        *audio_app = audio.audio_app;
                    }
                    Engine::PaperX { settings } => {
                        settings.audio_mode = audio.mode;
                        settings.audio_app = audio.audio_app;
                    }
                }
            }
            Action::CopyShared => {
                let Some(WallpaperProfile::Shared(profile)) =
                    self.saved.as_ref().map(|p| &p.profile)
                else {
                    return Err("No shared wallpaper to copy.".into());
                };
                let outputs = self
                    .topology
                    .snapshot()
                    .ok_or("No connected displays found.")?;
                for (i, output) in outputs.into_iter().enumerate() {
                    let mut engine = profile.engine.clone();
                    if i != 0 {
                        engine.disable_audio();
                        engine.disable_beat_clock();
                    }
                    let render = overrides.get(&output).map_or(profile.render, |prefs| {
                        crate::render_preferences::layer(profile.render, *prefs)
                    });
                    assignments.insert(output, Assignment { engine, render });
                }
            }
            _ => unreachable!(),
        }
        self.waiting = None;
        let candidate = self.independent_candidate(
            WallpaperProfile::Independent {
                assignments,
                overrides,
            },
            false,
            Some(id),
        )?;
        self.submit(gate, id, Submission::Request(candidate), emit)
    }

    fn prepare(
        &self,
        profile: ConfirmedProfile,
        renderer: Option<&OwnedRenderer>,
        restore: bool,
        paperx_catalog: &mut Option<Vec<crate::paperx::Hack>>,
    ) -> Result<Prepared, String> {
        let (payload, plan) = match &profile.engine {
            Engine::PaperX { .. } => {
                self.paperx_renderer
                    .as_ref()
                    .ok_or(crate::paperx::MISSING)?;
                crate::paperx::args(&profile).map_err(|e| e.to_string())?;
                self.validate_paperx_pool(&profile.engine, paperx_catalog)?;
                (None, ApplyPlan::StartOrReplace)
            }
            Engine::PaperToy { .. } => {
                let shader = wire::shader(&profile)?;
                (
                    Some(shader.payload(&self.dir)?.into_owned()),
                    Self::plan(renderer, &profile, &shader, restore),
                )
            }
            Engine::Drop { .. } => {
                let bin = self.drop_renderer.as_ref().ok_or(crate::drop::MISSING)?;
                crate::drop::args_at(bin, &profile, true).map_err(|e| e.to_string())?;
                (None, ApplyPlan::StartOrReplace)
            }
            Engine::Pipes { .. } => {
                self.pipes_renderer.as_ref().ok_or(crate::pipes::MISSING)?;
                crate::pipes::args(&profile).map_err(|e| e.to_string())?;
                (None, ApplyPlan::StartOrReplace)
            }
        };
        Ok(Prepared {
            startup: None,
            profile,
            payload,
            plan,
        })
    }

    fn spawn_slot(
        &mut self,
        prepared: Prepared,
        confirmed: bool,
        stop: &SaveStop,
        generation: u64,
    ) -> Result<Option<Slot>, String> {
        let Prepared {
            profile,
            payload,
            startup,
            ..
        } = prepared;
        // A read-only inspection can adopt a peer's saved record without
        // changing our children. Do not infer capture ownership from that
        // record: every capture launch is fenced against the actual live set.
        if profile.engine.audio_mode() != AudioMode::Off && self.current_audio_owner().is_some() {
            return Err(
                "Another running monitor still owns audio. Pause and Resume before moving capture."
                    .into(),
            );
        }
        if let Some(port) = profile.engine.beat_clock_port()
            && self
                .active
                .named()
                .any(|(_, slot)| slot.applied.engine.beat_clock_port() == Some(port))
        {
            return Err(format!(
                "Another running monitor still owns beat-clock port {port}. Pause and Resume before moving it."
            ));
        }
        let mut quiet = self.quiet.guard(&self.dir);
        let mut guard = || {
            quiet()?;
            if stop.requested() {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Wallpaper change cancelled",
                ))
            } else {
                Ok(())
            }
        };
        let renderer = match &profile.engine {
            Engine::PaperToy { .. } => {
                let (r, status) = match startup {
                    Some(staged) => Renderer::start_prepared(
                        &self.bin,
                        self.wallpaper_feed.as_ref(),
                        &profile,
                        staged,
                        self.stop.clone(),
                        &mut guard,
                    ),
                    None => Renderer::start(
                        &self.bin,
                        self.wallpaper_feed.as_ref(),
                        &self.runtime,
                        &profile,
                        payload.as_ref().unwrap(),
                        self.stop.clone(),
                        &mut guard,
                    ),
                }
                .map_err(|e| e.to_string())?;
                match status {
                    op if wire::is_ready(op) => Some(OwnedRenderer::PaperToy(r)),
                    wire::WAITING | wire::OUTPUT_LOST => None,
                    wire::RESOURCE_LIMIT => return Err(wire::LIMIT_HINT.into()),
                    _ => return Err(format!("Unexpected startup reply: {status:#x}")),
                }
            }
            Engine::PaperX { .. } => crate::paperx::PaperXRenderer::start(
                self.paperx_renderer
                    .as_deref()
                    .ok_or(crate::paperx::MISSING)?,
                &profile,
                &self.stop,
                guard,
                confirmed,
            )
            .map_err(|e| e.to_string())?
            .map(OwnedRenderer::PaperX),
            Engine::Drop { .. } => crate::drop::DropRenderer::start(
                self.drop_renderer.as_deref().unwrap(),
                &profile,
                &self.stop,
                guard,
                confirmed,
            )
            .map_err(|e| e.to_string())?
            .map(OwnedRenderer::Drop),
            Engine::Pipes { .. } => crate::pipes::PipesRenderer::start(
                self.pipes_renderer.as_deref().unwrap(),
                &profile,
                &self.stop,
                guard,
                confirmed,
            )
            .map_err(|e| e.to_string())?
            .map(OwnedRenderer::Pipes),
        };
        Ok(renderer.map(|renderer| Slot {
            renderer,
            applied: profile,
            generation,
            performance: Default::default(),
        }))
    }

    fn slot_control(
        &mut self,
        output: &str,
        op: u8,
        id: u64,
        bytes: &[u8],
        stop: &SaveStop,
    ) -> Result<u8, String> {
        let request = self
            .active
            .named_mut()
            .and_then(|slots| slots.get_mut(output))
            .and_then(|s| s.renderer.papertoy_mut())
            .ok_or("PaperToy slot stopped")?
            .request(op, id, bytes, &mut {
                let mut quiet = self.quiet.guard(&self.dir);
                move || {
                    quiet()?;
                    if stop.requested() {
                        Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "Wallpaper change cancelled",
                        ))
                    } else {
                        Ok(())
                    }
                }
            });
        match request {
            Ok(status) if status != wire::OUTPUT_LOST => Ok(status),
            result => {
                self.remove_slot(output);
                Err(format!(
                    "Renderer stopped on {output}: {}",
                    result
                        .err()
                        .map_or_else(|| "display lost".into(), |e| e.to_string())
                ))
            }
        }
    }

    fn prepare_trial(
        &mut self,
        key: &str,
        p: &Prepared,
        id: u64,
        stop: &SaveStop,
    ) -> Result<(), String> {
        let shader = wire::shader(&p.profile)?;
        let params =
            wire::encode_render_params(shader.brightness, shader.recipe, shader.audio_controls);
        let payload = p.payload.as_ref().unwrap();
        let (op, bytes, want) = match p.plan {
            ApplyPlan::ShaderTrial => (1, payload.to_vec(), wire::SWAPPED),
            ApplyPlan::ParamsTrial => (wire::OP_SET_PARAMS, params.to_vec(), wire::PARAMS_PREPARED),
            ApplyPlan::ShaderAndParamsTrial => (
                wire::OP_APPLY_WITH_PARAMS,
                [params.as_slice(), payload.as_slice()].concat(),
                wire::SWAPPED,
            ),
            _ => unreachable!(),
        };
        let reply = self.slot_control(key, op, id, &bytes, stop)?;
        if reply != want {
            return Err(format!(
                "PaperToy rejected the change on {key} ({reply:#x})."
            ));
        }
        Ok(())
    }

    pub(super) fn submit_independent(
        &mut self,
        gate: &Arc<PlaybackGate>,
        id: u64,
        submission: Submission,
        emit: &mut dyn FnMut(Report),
        quiet_exit: &mut Option<u64>,
    ) -> Result<String, String> {
        let from_quiet = quiet_exit.is_some();
        self.check_apply_policy(*quiet_exit)?;
        let (mut c, confirmed, explicit_request) = match submission {
            Submission::Request(c) => (c, false, true),
            Submission::Retry(c) => (c, false, false),
            Submission::Confirmed(c) => (c, true, false),
        };
        let change = c.independent.take().unwrap();
        let wallpaper = &change.wallpaper;
        let WallpaperProfile::Independent { assignments, .. } = wallpaper else {
            unreachable!()
        };
        let mut paperx_catalog = None;
        // Validate the explicit Apply target or entire Scene, even when an
        // assignment is offline or already playing. Never partially recall
        // a Scene whose rotation pool is invalid.
        for (key, assignment) in assignments {
            if c.scene || change.target.as_ref() == Some(key) {
                self.validate_paperx_pool(&assignment.engine, &mut paperx_catalog)
                    .map_err(|error| format!("{key}: {error}"))?;
            }
        }
        let previous_intent = self.read_witness(gate.directory())?;
        if self.read_checked_profile(previous_intent)? != c.expected {
            return Err(self.needs_inspection("Saved assignments changed before playback"));
        }
        let intent = if c.restore {
            None
        } else {
            store::preflight(c.expected.as_ref(), wallpaper).map_err(|e| e.to_string())?;
            Some(Intent::for_wallpaper(c.expected.as_ref(), wallpaper).map_err(|e| e.to_string())?)
        };
        let (prior, _) = self.editable_assignments();
        let topology = self.topology.snapshot();
        // Adding a peer does not apply to the existing native wallpaper.
        // Move its slot intact, including its transient performance state.
        let carried = match (&self.active, c.expected.as_ref().map(|s| &s.profile)) {
            (ActiveSet::Shared(Some(slot)), Some(WallpaperProfile::LegacyNamed(previous)))
                if matches!(
                    slot.renderer,
                    OwnedRenderer::PaperX(_) | OwnedRenderer::Pipes(_)
                ) && self.renderer_matches_saved
                    && slot.applied == *previous
                    && !from_quiet
                    && !c.restore
                    && !c.scene =>
            {
                match &previous.selected_output {
                    DisplayTarget::Named(key)
                        if change.target.as_ref().is_some_and(|target| target != key)
                            && topology
                                .as_ref()
                                .is_none_or(|outputs| outputs.contains(key))
                            && assignments.get(key) == prior.get(key)
                            && assignments.contains_key(key) =>
                    {
                        Some(key.clone())
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        let mut prepared = Vec::new();
        let mut skipped = Vec::new();
        let mut requested = BTreeSet::new();
        let mut resume_disconnected = BTreeSet::new();
        let mut microphone = None;
        for (key, assignment) in assignments {
            if carried.as_ref() == Some(key) {
                requested.insert(key.clone());
                continue;
            }
            if change
                .restore_only
                .as_ref()
                .is_some_and(|target| target != key)
            {
                continue;
            }
            if change.authorized_only
                && (!self.authorized_connectors.contains(key)
                    || assignment.engine.audio_mode().uses_microphone())
            {
                continue;
            }
            let target = c.scene || change.target.as_ref() == Some(key);
            let changed = prior.get(key) != Some(assignment);
            let carry_legacy = self.renderer_matches_saved
                && matches!(c.expected.as_ref().map(|s| &s.profile),
                    Some(WallpaperProfile::LegacyNamed(previous))
                    if previous.selected_output == DisplayTarget::Named(key.clone())
                        && matches!(&self.active, ActiveSet::Shared(Some(slot)) if &slot.applied == previous));
            if !c.restore && !changed && !target && !carry_legacy {
                continue;
            }
            let slot = self
                .active
                .named()
                .find(|(name, _)| *name == key)
                .map(|(_, slot)| slot);
            let launch = assignment.launch(key);
            // Explicit Apply, Recall and Resume restore confirmed intent.
            // Automatic fallback only recovers missing playback; it leaves
            // an otherwise unchanged running slot alone.
            let can_keep = slot.is_some_and(|s| {
                s.keeps_confirmed(&launch) || (change.authorized_only && s.applied == launch)
            });
            if can_keep && !c.scene {
                requested.insert(key.clone());
                continue;
            }
            if topology
                .as_ref()
                .is_some_and(|outputs| !outputs.contains(key))
            {
                if c.restore
                    && !change.authorized_only
                    && !assignment.engine.audio_mode().uses_microphone()
                {
                    resume_disconnected.insert(key.clone());
                }
                if !c.restore
                    && (target || (changed && assignment.engine.audio_mode() != AudioMode::Off))
                {
                    if from_quiet {
                        return Err(format!(
                            "Display {key} is not connected. Reconnect it and choose Apply again."
                        ));
                    }
                    let message = Self::waiting_message(&launch.selected_output);
                    c.independent = Some(change);
                    self.waiting = Some(c);
                    self.retry = true;
                    return Ok(message);
                }
                continue;
            }
            if c.scene && assignment.engine.audio_mode().uses_microphone() && !confirmed {
                // Recall is a new use of this saved capture mode, even when
                // the identical stream is already running on this output.
                microphone = Some(launch.clone());
            }
            if can_keep {
                requested.insert(key.clone());
                continue;
            }
            let p = match self.prepare(
                launch,
                slot.map(|s| &s.renderer),
                c.restore,
                &mut paperx_catalog,
            ) {
                Ok(plan) => plan,
                Err(error) if c.restore => {
                    skipped.push(format!("{key}: {error}"));
                    continue;
                }
                Err(error) => return Err(error),
            };
            if assignment.engine.audio_mode().uses_microphone()
                && !c.scene
                && p.plan == ApplyPlan::StartOrReplace
                && !confirmed
                && !(explicit_request
                    && !c.restore
                    && slot.is_some_and(|s| s.can_update_native(&p.profile)))
            {
                if from_quiet {
                    microphone = Some(p.profile.clone());
                } else {
                    c.profile = p.profile;
                    c.independent = Some(change);
                    self.microphone_prompt = Some((id, c));
                    return Err(
                        "Open Settings to confirm microphone capture for this wallpaper.".into(),
                    );
                }
            }
            requested.insert(key.clone());
            prepared.push((key.clone(), p));
        }
        if !from_quiet && let Some(profile) = microphone.take() {
            c.profile = profile;
            c.independent = Some(change);
            self.microphone_prompt = Some((id, c));
            return Err("Open Settings to confirm microphone capture for this wallpaper.".into());
        }
        // Start the audio owner last. In particular, replacing a previous
        // owner with a muted renderer must reap its capture before that point.
        prepared.sort_by_key(|(_, p)| p.profile.engine.audio_mode() != AudioMode::Off);
        let stop = SaveStop::default();
        if from_quiet {
            let preflight = (|| {
                for (_, p) in &mut prepared {
                    if p.plan == ApplyPlan::StartOrReplace
                        && let Some(bytes) = &p.payload
                    {
                        p.startup = Some(
                            Renderer::prepare_start(&self.runtime, &p.profile, bytes)
                                .map_err(|e| format!("Cannot stage wallpaper for startup: {e}"))?,
                        );
                    }
                    if let Ok(settings) = crate::drop::settings(&p.profile.engine)
                        && crate::drop::has_external_presets(settings)
                    {
                        self.check_drop_presets(settings, id, emit, &stop, *quiet_exit)?;
                    }
                }
                if if microphone.is_some() {
                    stop.take(true).is_some()
                } else {
                    stop.requested()
                } {
                    return Err(
                        "Monitor wallpaper Apply cancelled before exiting Quiet mode.".into(),
                    );
                }
                self.begin_prepared_apply(quiet_exit)
            })();
            if let Err(error) = preflight {
                stop.take(true);
                return Err(error);
            }
            if let Some(profile) = microphone {
                c.profile = profile;
                c.independent = Some(change);
                self.microphone_prompt = Some((id, c));
                return Err(
                    "Open Settings to confirm microphone capture for this wallpaper.".into(),
                );
            }
        }
        let mut progress = self.status_report(id, "Preparing monitor wallpapers…".into(), false);
        progress.save_progress = true;
        progress.save_stop = Some(stop.clone());
        emit(progress);
        let mut replaced = BTreeMap::new();
        let mut started = Vec::new();
        let mut trials = BTreeMap::new();
        let mut native_trials = BTreeMap::new();
        let mut unchanged = BTreeMap::new();
        let mut waiting_for = None;
        let epoch = self.quiet.epoch;
        let mut stopped_save = false;
        let mut needs_fresh_consent = false;
        let previous_shared = self.active.shared().is_some();
        let shared_matches = self.renderer_matches_saved
            && matches!(&self.active, ActiveSet::Shared(Some(slot))
                if c.expected.as_ref().and_then(|p| p.profile.single()) == Some(&slot.applied));
        if let Some(key) = &carried {
            let ActiveSet::Shared(Some(slot)) =
                std::mem::replace(&mut self.active, ActiveSet::Shared(None))
            else {
                unreachable!("carried native slot checked above");
            };
            self.active = ActiveSet::Independent(BTreeMap::from([(key.clone(), slot)]));
        } else {
            self.take_renderer();
        }
        if self.active.named_mut().is_none() {
            self.active = ActiveSet::Independent(BTreeMap::new());
        }
        let result = (|| {
            let removed: Vec<_> = self
                .active
                .named()
                .map(|(key, _)| key)
                .filter(|key| {
                    !assignments.contains_key(*key)
                        || topology
                            .as_ref()
                            .is_some_and(|outputs| !outputs.contains(*key))
                })
                .cloned()
                .collect();
            for key in removed {
                if let Some(old) = self.remove_slot(&key) {
                    replaced.insert(key, old);
                }
            }
            // A scene can swap two valid ports. Release replaced owners before
            // opening any new socket, regardless of monitor sort order.
            let next_ports: BTreeMap<_, _> = prepared
                .iter()
                .filter_map(|(key, p)| p.profile.engine.beat_clock_port().map(|port| (port, key)))
                .collect();
            let transfers: Vec<_> = self
                .active
                .named()
                .filter_map(|(key, slot)| {
                    let port = slot.applied.engine.beat_clock_port()?;
                    (next_ports.get(&port).is_some_and(|owner| *owner != key)
                        && prepared.iter().any(|(name, p)| {
                            name == key && p.profile.engine.beat_clock_port() != Some(port)
                        }))
                    .then(|| key.clone())
                })
                .collect();
            for key in transfers {
                self.check_quiet_transaction()?;
                if stop.requested() {
                    return Err("Wallpaper change cancelled.".into());
                }
                if let Some(old) = self.remove_slot(&key) {
                    replaced.insert(key, old);
                }
            }
            for (key, p) in prepared {
                self.check_quiet_transaction()?;
                if stop.requested() {
                    return Err("Wallpaper change cancelled.".into());
                }
                match p.plan {
                    ApplyPlan::StartOrReplace => {
                        if !from_quiet
                            && let Some(settings) = crate::drop::settings(&p.profile.engine)
                                .ok()
                                .filter(|s| crate::drop::has_external_presets(s))
                        {
                            self.check_drop_presets(settings, id, emit, &stop, None)?;
                        }
                        if !c.restore
                            && self.active.named().any(|(name, slot)| {
                                name == &key && slot.can_update_native(&p.profile)
                            })
                            && self.read_checked_profile(previous_intent)? != c.expected
                        {
                            return Err(self
                                .needs_inspection("Saved assignments changed before live update"));
                        }
                        if !c.restore
                            && let Some(slot) = self.active.named_mut().unwrap().get_mut(&key)
                            && slot.can_update_native(&p.profile)
                        {
                            let mut guard = self.quiet.guard(&self.dir);
                            let update = Slot::update_native(
                                &mut slot.renderer,
                                &slot.applied,
                                &p.profile,
                                || {
                                    guard()?;
                                    if stop.requested() || self.stop.load(Ordering::Acquire) {
                                        return Err(io::ErrorKind::Interrupted.into());
                                    }
                                    Ok(())
                                },
                            );
                            drop(guard);
                            if let Err(error) = &update
                                && matches!(p.profile.engine, Engine::PaperX { .. })
                                && crate::paperx::kept_previous(error)
                            {
                                return Err(format!(
                                    "{error}. The previous wallpaper on {key} is unchanged."
                                ));
                            }
                            if update.is_ok() {
                                native_trials.insert(key, p.profile);
                                continue;
                            }
                            // An error may have followed a successful live command.
                            // Reap the partially changed child before fallback.
                            if let Some(old) = self.remove_slot(&key) {
                                replaced.insert(key.clone(), old);
                            }
                            self.check_quiet_transaction()?;
                            if stop.requested() || self.stop.load(Ordering::Acquire) {
                                return Err("Wallpaper change cancelled.".into());
                            }
                            if self.read_checked_profile(previous_intent)? != c.expected {
                                return Err(self.needs_inspection(
                                    "Saved assignments changed before live fallback",
                                ));
                            }
                        }
                        if !confirmed
                            && p.profile.engine.audio_mode().uses_microphone()
                            && matches!(
                                p.profile.engine,
                                Engine::Drop { .. } | Engine::Pipes { .. } | Engine::PaperX { .. }
                            )
                        {
                            let title = match p.profile.engine {
                                Engine::Drop { .. } => "MilkDrop",
                                Engine::Pipes { .. } => "3D Pipes",
                                Engine::PaperX { .. } => crate::paperx::TITLE,
                                _ => unreachable!(),
                            };
                            c.profile = p.profile;
                            needs_fresh_consent = true;
                            return Err(format!(
                                "{title} live update failed. Confirm microphone capture to restart it."
                            ));
                        }
                        if let Some(old) = self.remove_slot(&key) {
                            replaced.insert(key.clone(), old);
                        }
                        if let Some(slot) = self.spawn_slot(p, confirmed, &stop, id)? {
                            self.active.named_mut().unwrap().insert(key.clone(), slot);
                            started.push(key);
                        } else if !c.restore {
                            waiting_for = Some(Self::waiting_message(&DisplayTarget::Named(key)));
                            return Err(waiting_for.clone().unwrap());
                        }
                    }
                    ApplyPlan::Unchanged => {
                        unchanged.insert(key, p.profile);
                    }
                    _ => {
                        self.prepare_trial(&key, &p, id, &stop)?;
                        trials.insert(key, p.profile);
                    }
                }
            }
            self.check_quiet_transaction()?;
            if let Some(intent) = intent {
                let expected = c.expected.clone();
                let next = wallpaper.clone();
                let settlement = self.save_while_watching(
                    gate,
                    id,
                    emit,
                    false,
                    Some(&stop),
                    !native_trials.is_empty(),
                    move |dir, gate| {
                        intent.publish(gate.directory())?;
                        store::save_wallpaper(dir, expected.as_ref(), &next)
                    },
                )?;
                let uncertain = matches!(
                    &settlement.result,
                    Err(_) | Ok(Err(StoreError::DurabilityUncertain(_)))
                );
                if settlement.revoked.is_some() || uncertain {
                    stopped_save = true;
                    self.stop_renderers();
                    self.paused = true;
                    self.defer_restore = true;
                    match self.read_profile() {
                        Ok(visible) if intent.check(visible.as_ref()).is_ok() => {
                            self.adopt_saved(visible);
                            if !uncertain {
                                return Err("Save interrupted; playback stopped. Resume uses the saved wallpapers.".into());
                            }
                        }
                        _ => (),
                    }
                    return Err(self.needs_inspection(
                        "Save interrupted or not confirmed durable; playback stopped",
                    ));
                }
                match settlement.result.unwrap() {
                    Ok(revision) => {
                        self.adopt_published(SavedProfile::for_save(
                            revision,
                            wallpaper.clone(),
                            c.expected.as_ref(),
                        ));
                        if let Some(key) = &carried
                            && let Some(slot) =
                                self.active.named_mut().and_then(|slots| slots.get_mut(key))
                        {
                            // Independent launch profiles store overrides separately.
                            slot.applied.overrides.clear();
                            if let PerformanceState::Tuned(profile) = &mut slot.performance {
                                profile.overrides.clear();
                            }
                        }
                        for (key, profile) in std::mem::take(&mut trials) {
                            if self.slot_control(&key, 2, id, &[], &stop) != Ok(wire::FINALIZED) {
                                self.remove_slot(&key);
                                skipped.push(format!("Playback unconfirmed on {key}."));
                                continue;
                            }
                            let shader = wire::shader(&profile)?;
                            let slot = self.active.named_mut().unwrap().get_mut(&key).unwrap();
                            let renderer = slot.renderer.papertoy_mut().unwrap();
                            renderer.brightness = shader.brightness;
                            renderer.recipe = shader.recipe;
                            renderer.audio_controls = shader.audio_controls;
                            renderer.content_id = shader.content_id();
                            slot.applied = profile;
                            slot.generation = id;
                        }
                        for (key, profile) in unchanged
                            .into_iter()
                            .chain(std::mem::take(&mut native_trials))
                        {
                            if let Some(slot) = self.active.named_mut().unwrap().get_mut(&key) {
                                slot.applied = profile;
                                slot.generation = id;
                            }
                        }
                        self.confirmed_apply = c.apply_id;
                        if let Err(e) = intent.retire(gate.directory()) {
                            eprintln!("Papertoy: Cannot retire playback recovery record: {e}");
                        }
                    }
                    Err(e) => {
                        if previous_intent.is_none() {
                            let _ = intent.retire(gate.directory());
                        }
                        if matches!(
                            e,
                            StoreError::Conflict { .. }
                                | StoreError::Corrupt(_)
                                | StoreError::UnsupportedVersion(_)
                        ) {
                            return Err(self.needs_inspection(format!(
                                "Could not save monitor assignments: {e}"
                            )));
                        }
                        return Err(format!("Could not save monitor assignments: {e}"));
                    }
                }
            }
            if c.restore || self.active.is_running() {
                self.paused = false;
                self.defer_restore = false;
            }
            self.retry = false;
            // Only authorize slots this operation actually applied or
            // explicitly resumed. A peer's untouched assignment is not
            // authorized just because it rode along in the saved record.
            self.authorized_connectors.extend(
                self.active
                    .named()
                    .filter(|(key, _)| requested.contains(*key))
                    .map(|(key, _)| key.clone()),
            );
            // Resume authorizes the saved non-microphone assignments even
            // if an output is absent. Record that absence now: it may connect
            // before the worker's next topology poll.
            self.authorized_connectors
                .extend(resume_disconnected.iter().cloned());
            self.disconnected.extend(resume_disconnected);
            self.renderer_matches_saved = false;
            let detail = if skipped.is_empty() {
                String::new()
            } else {
                format!(" {}", skipped.join(" "))
            };
            Ok(format!(
                "{} monitor wallpapers ({} running).{detail}",
                if c.restore { "Restored" } else { "Confirmed" },
                self.active.named().count()
            ))
        })();
        self.refresh_quiet();
        // Keep the stop slot open while reversing live changes. Each wait
        // checks the same slot; a stop must not wait behind another monitor.
        if result.is_err() && !stopped_save && self.saved == c.expected && self.quiet.epoch == epoch
        {
            while !stop.requested() && !self.stop.load(Ordering::Acquire) {
                let Some((key, next)) = native_trials.pop_first() else {
                    break;
                };
                let restored = if let Some(slot) = self.active.named_mut().unwrap().get_mut(&key) {
                    let mut guard = self.quiet.guard(&self.dir);
                    Slot::update_native(&mut slot.renderer, &next, &slot.applied, || {
                        guard()?;
                        if stop.requested() || self.stop.load(Ordering::Acquire) {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        Ok(())
                    })
                    .is_ok()
                } else {
                    false
                };
                if !restored && let Some(old) = self.remove_slot(&key) {
                    replaced.insert(key, old);
                }
            }
        }
        if let Some(quiet) = stop.take(true) {
            self.stop_renderers();
            self.paused = true;
            self.defer_restore = true;
            self.waiting = None;
            return Err(if quiet {
                self.set_quiet(true).unwrap_or_else(|e| e)
            } else {
                "Paused. Monitor wallpaper change cancelled.".into()
            });
        }
        self.refresh_quiet();
        // A successful replacement on disk is the authority after FINALIZE;
        // never roll it back to the old snapshot or restart capture implicitly.
        if result.is_err()
            && !stopped_save
            && self.saved == c.expected
            && self.quiet.epoch == epoch
            && !self.stop.load(Ordering::Acquire)
        {
            for key in started {
                self.remove_slot(&key);
            }
            for key in trials.keys() {
                if self.slot_control(key, 3, id, &[], &stop) != Ok(wire::ROLLED_BACK) {
                    self.remove_slot(key);
                }
            }
            if self.recovery && self.saved.is_some() && !self.active.is_running() {
                self.paused = true;
            }
            if !self.recovery && self.read_profile().is_ok_and(|p| p == c.expected) {
                for (key, old) in replaced {
                    if old.engine.audio_mode().uses_microphone() {
                        continue;
                    }
                    if self
                        .topology
                        .snapshot()
                        .is_some_and(|outputs| !outputs.contains(&key))
                    {
                        continue;
                    }
                    if let Ok(plan) = self.prepare(old, None, true, &mut None)
                        && let Ok(Some(slot)) = self.spawn_slot(plan, false, &stop, id)
                    {
                        self.active.named_mut().unwrap().insert(key, slot);
                    }
                }
                if previous_shared {
                    if let Some(key) = &carried
                        && let Some(slot) = self.active.named_mut().unwrap().remove(key)
                    {
                        self.active = ActiveSet::Shared(Some(slot));
                        self.paused = false;
                    } else if !shared_matches {
                        self.paused = self.saved.is_some();
                        let why = result.unwrap_err();
                        return Err(format!("{why} {}", self.needs_inspection("The saved shared wallpaper was not the one playing; no wallpaper was restarted")));
                    } else {
                        self.paused = self.saved.is_some();
                        if c.expected
                            .as_ref()
                            .and_then(|p| p.profile.single())
                            .is_some_and(|p| !p.engine.audio_mode().uses_microphone())
                        {
                            let _ = self.restore_previous(gate, id, emit);
                        }
                    }
                }
            }
            if let Some(key) = &carried {
                // If rollback could not establish the old launcher identity,
                // do not retain a provisional independent assignment.
                self.remove_slot(key);
            }
            if let Some(message) = waiting_for
                && !self.recovery
            {
                c.independent = Some(change);
                self.waiting = Some(c);
                self.retry = true;
                return Ok(message);
            }
        }
        // Revocation or an uncertain save must not leave a provisional style
        // change running under an older applied snapshot.
        for key in native_trials.keys() {
            self.remove_slot(key);
        }
        if needs_fresh_consent
            && !self.recovery
            && !self.quiet().blocks_playback()
            && !self.stop.load(Ordering::Acquire)
        {
            c.independent = Some(change);
            self.microphone_prompt = Some((id, c));
        }
        result
    }

    pub(super) fn poll_independent_loss(&mut self) -> Option<String> {
        let (topology, removed) = self.topology.observe();
        if let (Some(WallpaperProfile::Independent { assignments, .. }), Some(topology)) =
            (self.saved.as_ref().map(|s| &s.profile), &topology)
        {
            for key in assignments.keys() {
                if !topology.contains(key) || removed.contains(key) {
                    self.disconnected.insert(key.clone());
                    self.pending_reconnect.remove(key);
                }
            }
        }
        let mut lost = Vec::new();
        for (key, slot) in self.active.named_mut().into_iter().flatten() {
            if removed.contains(key)
                || topology.as_ref().is_some_and(|t| !t.contains(key))
                || !matches!(
                    slot.renderer
                        .poll_output_lost(&mut self.quiet.guard(&self.dir)),
                    Ok(false)
                )
            {
                lost.push(key.clone());
            }
        }
        for key in &lost {
            if removed.contains(key) || topology.as_ref().is_some_and(|t| !t.contains(key)) {
                self.disconnected.insert(key.clone());
                self.pending_reconnect.remove(key);
            }
            self.remove_slot(key);
        }
        (!lost.is_empty()).then(|| format!("Wallpaper stopped on {}.", lost.join(", ")))
    }

    pub(super) fn watch_independent(&mut self) -> Option<String> {
        let loss = self.poll_independent_loss();
        let (Some(saved), Some(topology)) = (self.saved.clone(), self.topology.snapshot()) else {
            return loss;
        };
        let WallpaperProfile::Independent { assignments, .. } = &saved.profile else {
            self.disconnected.clear();
            self.pending_reconnect.clear();
            return loss;
        };
        self.disconnected
            .retain(|key| assignments.contains_key(key));
        self.pending_reconnect
            .retain(|key| assignments.contains_key(key));
        for (key, assignment) in assignments {
            if !self.authorized_connectors.contains(key)
                || assignment.engine.audio_mode().uses_microphone()
            {
                self.disconnected.remove(key);
                self.pending_reconnect.remove(key);
            } else if !topology.contains(key) {
                self.disconnected.insert(key.clone());
                self.pending_reconnect.remove(key);
            } else if self.disconnected.remove(key) {
                self.pending_reconnect.insert(key.clone());
            }
        }
        if self.pending_reconnect.is_empty()
            || self.paused
            || self.defer_restore
            || self.recovery
            || self.quiet().blocks_playback()
            || self.active.shared().is_some()
            || self.microphone_prompt.is_some()
        {
            return loss;
        }
        let Ok(gate) = self.playback_gate() else {
            return loss;
        };
        let witness = match self.read_witness(gate.directory()) {
            Ok(witness) => witness,
            Err(text) => return Some(text),
        };
        match self.read_checked_profile(witness) {
            Ok(actual) if actual.as_ref() == Some(&saved) => (),
            Ok(_) => {
                return Some(self.needs_inspection("Saved assignments changed before reconnect"));
            }
            Err(text) => return Some(text),
        }
        let mut restored = Vec::new();
        for key in std::mem::take(&mut self.pending_reconnect) {
            if self.active.named().any(|(name, _)| *name == key) {
                continue;
            }
            if let Ok(p) = self.prepare(assignments[&key].launch(&key), None, true, &mut None)
                && let Ok(Some(slot)) = self.spawn_slot(p, false, &SaveStop::default(), 0)
            {
                if self.active.named_mut().is_none() {
                    self.active = ActiveSet::Independent(BTreeMap::new());
                }
                self.active.named_mut().unwrap().insert(key.clone(), slot);
                restored.push(key.clone());
            }
        }
        if restored.is_empty() {
            loss
        } else {
            Some(format!("Restored wallpaper on {}.", restored.join(", ")))
        }
    }
}
