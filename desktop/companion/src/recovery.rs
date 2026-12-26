//! A durable witness for one save. Only the playback-gate owner may publish or retire it.
use papertoy_profile_store::{
    AudioMode, AudioRecipe, ConfirmedProfile, DisplayTarget, RenderPreferences, SavedProfile,
    WallpaperProfile,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::PathBuf,
};

pub(crate) const NAME: &std::ffi::CStr = c".playback-recovery";
const MAGIC: &[u8; 8] = b"RPINT1\0\0";
const SIZE: usize = 73;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Intent {
    prior: Option<blake3::Hash>,
    candidate: blake3::Hash,
}

impl Intent {
    pub(crate) fn new(
        prior: Option<&SavedProfile>,
        candidate: &ConfirmedProfile,
    ) -> io::Result<Self> {
        Self::for_wallpaper(prior, &candidate.clone().into())
    }

    pub(crate) fn for_wallpaper(
        prior: Option<&SavedProfile>,
        candidate: &WallpaperProfile,
    ) -> io::Result<Self> {
        let revision = prior
            .map_or(0, |p| p.revision)
            .checked_add(1)
            .ok_or_else(|| io::Error::other("profile revision exhausted"))?;
        let candidate = SavedProfile::for_save(revision, candidate.clone(), prior);
        Ok(Self {
            prior: prior.map(wallpaper_identity),
            candidate: wallpaper_identity(&candidate),
        })
    }

    pub(crate) fn check(self, visible: Option<&SavedProfile>) -> io::Result<()> {
        let found = visible.map(wallpaper_identity);
        if found == self.prior || found == Some(self.candidate) {
            Ok(())
        } else {
            Err(io::Error::other(
                "Saved wallpaper is neither the previous record nor the attempted save. Playback remains blocked; restore a known matching profile before retrying",
            ))
        }
    }

    pub(crate) fn publish(self, dir: &File) -> io::Result<()> {
        let mut bytes = [0; SIZE];
        bytes[..8].copy_from_slice(MAGIC);
        if let Some(prior) = self.prior {
            bytes[8] = 1;
            bytes[9..41].copy_from_slice(prior.as_bytes());
        }
        bytes[41..].copy_from_slice(self.candidate.as_bytes());
        let parent = directory_path(dir);
        let mut stage = tempfile::NamedTempFile::with_prefix_in(".playback-recovery-", &parent)?;
        stage
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        stage.write_all(&bytes)?;
        stage.as_file().sync_all()?;
        stage.persist(parent.join(NAME.to_str().unwrap()))?;
        dir.sync_all()
    }

    pub(crate) fn retire(self, dir: &File) -> io::Result<()> {
        if read(dir)? == Some(self) {
            // Called only after a definite outcome. Failure to persist this
            // unlink can conservatively restore the witness after a crash.
            fs::remove_file(directory_path(dir).join(NAME.to_str().unwrap()))?;
        }
        Ok(())
    }
}

pub(crate) fn read(dir: &File) -> io::Result<Option<Intent>> {
    // SAFETY: dir and NAME remain live through openat. O_PATH inspects the
    // inode without opening an unsafe FIFO, device, or final symlink target.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            NAME.as_ptr(),
            libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(e)
        };
    }
    // SAFETY: openat transferred a new fd.
    let pin = unsafe { File::from_raw_fd(fd) };
    let meta = pin.metadata()?;
    let invalid = || {
        io::Error::other(
            "Playback recovery record is invalid or unreadable; playback remains blocked",
        )
    };
    // nlink may be zero if a draft-only reader raced an atomic replacement.
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o7777 != 0o600
        || meta.nlink() > 1
        || meta.len() != SIZE as u64
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    File::open(directory_path(&pin))?
        .take(SIZE as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() != SIZE || &bytes[..8] != MAGIC {
        return Err(invalid());
    }
    let prior = match bytes[8] {
        0 if bytes[9..41] == [0; 32] => None,
        1 => Some(blake3::Hash::from_bytes(bytes[9..41].try_into().unwrap())),
        _ => return Err(invalid()),
    };
    Ok(Some(Intent {
        prior,
        candidate: blake3::Hash::from_bytes(bytes[41..].try_into().unwrap()),
    }))
}

fn directory_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn wallpaper_identity(record: &SavedProfile) -> blake3::Hash {
    let revision = record.revision;
    match &record.profile {
        WallpaperProfile::Shared(p) if record.is_v3() => {
            let mut h = blake3::Hasher::new();
            h.update(b"RunePaper playback intent v3\0");
            h.update(&revision.to_le_bytes());
            text(&mut h, "shared");
            h.update(identity(revision, p).as_bytes());
            h.finalize()
        }
        WallpaperProfile::Shared(p) | WallpaperProfile::LegacyNamed(p) => identity(revision, p),
        WallpaperProfile::Independent {
            assignments,
            overrides,
        } => {
            let mut h = blake3::Hasher::new();
            h.update(b"RunePaper playback intent v3\0");
            h.update(&revision.to_le_bytes());
            text(&mut h, "independent");
            h.update(&(overrides.len() as u64).to_le_bytes());
            for (output, prefs) in overrides {
                text(&mut h, output);
                preferences(&mut h, *prefs);
            }
            h.update(&(assignments.len() as u64).to_le_bytes());
            for (output, assignment) in assignments {
                text(&mut h, output);
                h.update(identity(revision, &assignment.launch(output)).as_bytes());
            }
            h.finalize()
        }
    }
}

fn identity(revision: i64, profile: &ConfirmedProfile) -> blake3::Hash {
    // Pin this version's identity independently of TOML formatting.
    // Exhaustive destructuring makes additions to the saved model explicit.
    use papertoy_profile_store::{
        AudioSettings, AudioVisualStyle, BundleRef, Engine, PaperToyContent, PipesJoints,
        PipesTheme,
    };
    let ConfirmedProfile {
        selected_output,
        render,
        overrides,
        engine,
    } = profile;
    let mut h = blake3::Hasher::new();
    let legacy = profile.legacy_glsl().is_some();
    h.update(if legacy {
        b"RunePaper playback intent v1\0"
    } else {
        b"RunePaper playback intent v2\0"
    });
    h.update(&revision.to_le_bytes());
    match engine {
        Engine::PaperToy { content, .. } => match content {
            PaperToyContent::Glsl {
                shader_path,
                shader_source,
            } => {
                if !legacy {
                    h.update(&[0, 0]);
                }
                text(&mut h, shader_path);
                text(&mut h, shader_source);
            }
            PaperToyContent::Bundle {
                origin,
                snapshot: BundleRef { blake3, bytes },
            } => {
                h.update(&[0, 1]);
                text(&mut h, origin);
                text(&mut h, blake3);
                h.update(&bytes.to_le_bytes());
            }
        },
        Engine::PaperX { settings } => {
            h.update(&[3]);
            let papertoy_profile_store::PaperXSettings {
                hack,
                fps,
                render_scale,
                transition_ms,
                rotation,
                category,
                excluded_hacks,
                ..
            } = settings;
            text(&mut h, hack);
            h.update(&fps.to_le_bytes());
            h.update(&f32::from(*render_scale).to_le_bytes());
            // Keep historical PaperX intent identities byte-for-byte for old settings.
            use papertoy_profile_store::PaperXRotation;
            if !rotation.is_fixed() || !category.is_all() || !excluded_hacks.is_empty() {
                h.update(b"paperx rotation v1\0");
                match rotation {
                    PaperXRotation::Fixed => {
                        h.update(&[0]);
                    }
                    PaperXRotation::IntervalSeconds(seconds) => {
                        h.update(&[1]);
                        h.update(&seconds.to_le_bytes());
                    }
                    PaperXRotation::BeatBars { bars, port } => {
                        h.update(&[2]);
                        h.update(&bars.to_le_bytes());
                        h.update(&port.to_le_bytes());
                    }
                }
                text(&mut h, category.flag());
                h.update(&(excluded_hacks.len() as u64).to_le_bytes());
                for id in excluded_hacks {
                    text(&mut h, id);
                }
            }
            if *transition_ms != 0 {
                h.update(b"paperx transition ms\0");
                h.update(&transition_ms.to_le_bytes());
            }
            if settings.audio_mode != AudioMode::Off
                || settings.audio_app.is_some()
                || settings.fx().iter().any(|v| *v != 0.)
                || !settings.beat_clock.is_default()
            {
                h.update(b"paperx round 9 audio fx v1\0");
                h.update(&[match settings.audio_mode {
                    AudioMode::Off => 0,
                    AudioMode::SystemPlayback => 1,
                    AudioMode::Microphone => 2,
                    AudioMode::SystemAndMicrophone => 3,
                }]);
                if let Some(app) = &settings.audio_app {
                    h.update(&[1]);
                    text(&mut h, app);
                } else {
                    h.update(&[0]);
                }
                for value in settings.fx() {
                    h.update(&(if value == 0. { 0. } else { value }).to_le_bytes());
                }
                h.update(&[u8::from(settings.beat_clock.enabled)]);
                h.update(&settings.beat_clock.port.to_le_bytes());
            }
        }
        Engine::Drop { settings } => {
            use papertoy_profile_store::{AudioMode, DropCycle, DropPreset, DropSettings};
            let DropSettings {
                preset,
                deck_b,
                deck_b_bundled,
                blend_mode,
                blend_weight,
                kaleidoscope,
                hue_shift,
                saturation,
                brightness,
                preset_duration,
                cycle,
                beat_sensitivity,
                audio,
                bloom,
                mirror,
                vignette,
                chromatic,
                beat_clock,
                audio_app: _,
                hardcut: _,
                speed: _,
            } = settings;
            h.update(&[2]);
            match preset {
                DropPreset::Bundled {} | DropPreset::MashupSlots { .. } => {
                    h.update(&[0]);
                }
                DropPreset::File { path } => {
                    h.update(&[1]);
                    text(&mut h, path);
                }
                DropPreset::Milk2 { path, .. } => {
                    h.update(&[5]);
                    text(&mut h, path);
                }
                DropPreset::Directory { path } => {
                    h.update(&[2]);
                    text(&mut h, path);
                }
                DropPreset::BundledPreset { name } => {
                    h.update(&[3]);
                    text(&mut h, name);
                }
                DropPreset::Mashup { seed, dir } => {
                    h.update(&[4]);
                    h.update(&seed.to_le_bytes());
                    h.update(&[dir.is_some() as u8]);
                    if let Some(dir) = dir {
                        text(&mut h, dir);
                    }
                }
            }
            // Keep the exact old bytes for absent Deck B (0) and files (1).
            match (deck_b, deck_b_bundled) {
                (None, None) => {
                    h.update(&[0]);
                }
                (Some(path), None) => {
                    h.update(&[1]);
                    text(&mut h, path);
                }
                (None, Some(name)) => {
                    h.update(&[2]);
                    text(&mut h, name);
                }
                (Some(path), Some(name)) => {
                    // Validation rejects this state; still keep its identity distinct.
                    h.update(&[3]);
                    text(&mut h, path);
                    text(&mut h, name);
                }
            }
            text(&mut h, crate::drop::blend_name(*blend_mode));
            h.update(&[*kaleidoscope]);
            for number in [
                blend_weight,
                hue_shift,
                saturation,
                brightness,
                preset_duration,
                beat_sensitivity,
            ] {
                h.update(&f64::from(*number).to_le_bytes());
            }
            h.update(&[match audio {
                AudioMode::Off => 0,
                AudioMode::SystemPlayback => 1,
                AudioMode::Microphone => 2,
                AudioMode::SystemAndMicrophone => 3,
            }]);
            if f64::from(*bloom) != 0.0 || !mirror.is_off() {
                h.update(b"drop-fx\0");
                h.update(&f64::from(*bloom).to_le_bytes());
                text(&mut h, mirror.as_str());
            }
            if f64::from(*vignette) != 0. || f64::from(*chromatic) != 0. {
                h.update(b"drop-post-fx\0");
                h.update(&f64::from(*vignette).to_le_bytes());
                h.update(&f64::from(*chromatic).to_le_bytes());
            }
            if !beat_clock.is_default() {
                h.update(b"drop-beat-clock\0");
                h.update(&[beat_clock.enabled as u8]);
                h.update(&beat_clock.port.to_le_bytes());
            }
            if let DropCycle::Seconds(n) | DropCycle::Bars(n) = cycle {
                h.update(b"drop cycle\0");
                h.update(&[u8::from(matches!(cycle, DropCycle::Bars(_)))]);
                h.update(&n.to_le_bytes());
            }
        }
        Engine::Pipes {
            theme,
            joints,
            seed,
            speed,
            pipe_count,
            camera,
            camera_speed,
            radius,
            finish,
            wireframe,
            glow,
            pulse,
            audio,
            audio_app: _,
            beat_clock,
        } => {
            h.update(&[
                1,
                match theme {
                    PipesTheme::Classic => 0,
                    PipesTheme::Jade => 1,
                    PipesTheme::Everforest => 2,
                    PipesTheme::Cyber => 3,
                    PipesTheme::Copper => 4,
                    PipesTheme::Mono => 5,
                    PipesTheme::Nord => 6,
                    PipesTheme::Sunset => 7,
                    PipesTheme::Tokyo => 8,
                    PipesTheme::Amber => 9,
                    PipesTheme::Vapor => 10,
                    PipesTheme::Aurora => 11,
                    PipesTheme::Catppuccin => 12,
                    PipesTheme::Gruvbox => 13,
                    PipesTheme::Dracula => 14,
                    PipesTheme::Rosepine => 15,
                },
                match joints {
                    PipesJoints::Classic => 0,
                    PipesJoints::Mixed => 1,
                    PipesJoints::Teapot => 2,
                    PipesJoints::Crystal => 3,
                    PipesJoints::Gear => 4,
                },
                seed.is_some() as u8,
            ]);
            if let Some(seed) = seed {
                h.update(&seed.to_le_bytes());
            }
            if speed.is_some() || pipe_count.is_some() {
                h.update(b"pipes-motion\0");
                h.update(&[u8::from(speed.is_some()), pipe_count.unwrap_or(0)]);
                if let Some(speed) = speed {
                    h.update(&f64::from(*speed).to_le_bytes());
                }
            }
            if !camera.is_static() || !finish.is_glossy() || *audio != AudioMode::Off {
                use papertoy_profile_store::{PipesCamera::*, PipesFinish::*};
                h.update(b"pipes-style-audio\0");
                h.update(&[
                    match camera {
                        Static => 0,
                        Orbit => 1,
                        Drift => 2,
                    },
                    match finish {
                        Glossy => 0,
                        Matte => 1,
                        Metallic => 2,
                    },
                    match audio {
                        AudioMode::Off => 0,
                        AudioMode::SystemPlayback => 1,
                        AudioMode::Microphone => 2,
                        AudioMode::SystemAndMicrophone => 3,
                    },
                ]);
            }
            if *wireframe {
                h.update(b"pipes-wireframe\0");
                h.update(&[1]);
            }
            if !beat_clock.is_default() {
                h.update(b"pipes-beat-clock\0");
                h.update(&[beat_clock.enabled as u8]);
                h.update(&beat_clock.port.to_le_bytes());
            }
            if !camera_speed.is_one() || !radius.is_one() || *glow {
                h.update(b"pipes-geometry-motion-glow\0");
                h.update(&f64::from(*camera_speed).to_le_bytes());
                h.update(&f64::from(*radius).to_le_bytes());
                h.update(&[u8::from(*glow)]);
            }
            if !pulse.is_zero() {
                h.update(b"pipes pulse\0");
                h.update(&f64::from(*pulse).to_le_bytes());
            }
        }
    }
    match selected_output {
        DisplayTarget::All => {
            h.update(&[0]);
        }
        DisplayTarget::Named(name) => {
            h.update(&[1]);
            text(&mut h, name);
        }
    }
    let controls = if let Engine::PaperToy {
        brightness,
        audio:
            AudioSettings {
                mode: audio,
                audio_app: _,
                recipe,
                controls,
                beat_clock,
            },
        content: _,
    } = engine
    {
        h.update(&[
            *brightness,
            match audio {
                AudioMode::Off => 0,
                AudioMode::SystemPlayback => 1,
                AudioMode::Microphone => 2,
                AudioMode::SystemAndMicrophone => 3,
            },
            recipe.wire_id(),
        ]);
        Some((controls, beat_clock))
    } else {
        None
    };
    preferences(&mut h, *render);
    h.update(&(overrides.len() as u64).to_le_bytes());
    for (name, prefs) in overrides {
        text(&mut h, name);
        preferences(&mut h, *prefs);
    }
    // Keep existing v1 recovery witnesses valid for default controls.
    if let Some((audio_controls, beat_clock)) = controls
        && (!legacy || *audio_controls != Default::default())
    {
        h.update(&[
            audio_controls.time_reactive as u8,
            audio_controls.visual_reactive as u8,
            audio_controls.recipe_strength_percent,
        ]);
        h.update(&audio_controls.time_strength_percent.to_le_bytes());
        h.update(&audio_controls.visual_strength_percent.to_le_bytes());
        // Absence preserves witnesses written before these two fields existed.
        if !legacy
            && (audio_controls.visual_style != AudioVisualStyle::Blend
                || audio_controls.bind_audio_channel0)
        {
            h.update(&[
                audio_controls.visual_style.wire_id(),
                audio_controls.bind_audio_channel0 as u8,
            ]);
        }
        if !legacy && !beat_clock.is_default() {
            h.update(b"papertoy-beat-clock\0");
            h.update(&[beat_clock.enabled as u8]);
            h.update(&beat_clock.port.to_le_bytes());
        }
    }
    if !matches!(engine, Engine::PaperX { .. })
        && let Some(app) = engine.audio_app()
    {
        h.update(b"audio app\0");
        text(&mut h, app);
    }
    if let Engine::Drop { settings } = engine {
        if let papertoy_profile_store::DropPreset::Milk2 {
            override_blend,
            override_weight,
            ..
        } = settings.preset
            && (override_blend || override_weight)
        {
            h.update(b"drop milk2 overrides\0");
            h.update(&[u8::from(override_blend), u8::from(override_weight)]);
        }
        if !settings.hardcut.is_off() {
            h.update(b"drop hardcut\0");
            text(&mut h, settings.hardcut.as_str());
        }
        if settings.speed != 1.0 {
            h.update(b"drop speed\0");
            h.update(&settings.speed.to_le_bytes());
        }
        if let Some(slots) = settings.preset.mashup_slots() {
            h.update(b"drop mashup slots\0");
            for name in slots {
                text(&mut h, name);
            }
        }
    }
    h.finalize()
}

fn text(h: &mut blake3::Hasher, value: &str) {
    h.update(&(value.len() as u64).to_le_bytes());
    h.update(value.as_bytes());
}

fn preferences(
    h: &mut blake3::Hasher,
    RenderPreferences {
        resolution,
        render_scale_percent,
        fps_cap,
    }: RenderPreferences,
) {
    if let Some([w, h_px]) = resolution {
        h.update(&[1]);
        h.update(&w.to_le_bytes());
        h.update(&h_px.to_le_bytes());
    } else if let Some(percent) = render_scale_percent {
        h.update(&[2, percent]);
    } else {
        h.update(&[0]);
    }
    if let Some(fps) = fps_cap {
        h.update(&[1]);
        h.update(&fps.to_le_bytes());
    } else {
        h.update(&[0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use papertoy_profile_store::{
        self as store, AudioSettings, BundleRef, Engine, PaperToyContent, PipesJoints, PipesTheme,
    };

    fn glsl(mode: AudioMode) -> ConfirmedProfile {
        ConfirmedProfile {
            selected_output: DisplayTarget::Named("DP-1".into()),
            render: RenderPreferences {
                fps_cap: Some(30),
                ..Default::default()
            },
            overrides: Default::default(),
            engine: Engine::PaperToy {
                content: PaperToyContent::Glsl {
                    shader_path: "/test".into(),
                    shader_source: "exact\r\n".into(),
                },
                brightness: 42,
                audio: AudioSettings {
                    mode,
                    recipe: AudioRecipe::SoftGlow,
                    controls: Default::default(),
                    audio_app: None,
                    beat_clock: Default::default(),
                },
            },
        }
    }
    fn modern() -> [ConfirmedProfile; 4] {
        let mut bundle = glsl(AudioMode::SystemPlayback);
        let Engine::PaperToy { content, .. } = &mut bundle.engine else {
            panic!()
        };
        *content = PaperToyContent::Bundle {
            origin: "/test.ptbundle".into(),
            snapshot: BundleRef {
                blake3: blake3::hash(b"test").to_string(),
                bytes: 4,
            },
        };
        let pipes = ConfirmedProfile {
            engine: Engine::Pipes {
                theme: PipesTheme::Jade,
                speed: None,
                pipe_count: None,
                joints: PipesJoints::Mixed,
                seed: Some(u64::MAX),
                camera: Default::default(),
                finish: Default::default(),
                wireframe: false,
                glow: false,
                pulse: Default::default(),
                camera_speed: store::DropNumber::one(),
                radius: store::DropNumber::one(),
                audio: Default::default(),
                audio_app: None,
                beat_clock: Default::default(),
            },
            ..bundle.clone()
        };
        [
            bundle,
            glsl(AudioMode::Microphone),
            glsl(AudioMode::SystemAndMicrophone),
            pipes,
        ]
    }

    #[test]
    fn round8_identity_extends_each_engine_and_rejects_cross_intent_recovery() {
        use store::{DropHardcut, DropPreset};
        let mut seen = std::collections::BTreeSet::new();
        for mut p in [
            glsl(AudioMode::SystemPlayback),
            crate::pipes::fixture(),
            crate::drop::fixture(),
        ] {
            match &mut p.engine {
                Engine::Drop { settings } => settings.audio = AudioMode::SystemPlayback,
                Engine::Pipes { audio, .. } => *audio = AudioMode::SystemPlayback,
                _ => (),
            }
            let original = p.clone();
            assert!(seen.insert(identity(9, &p).to_string()));
            for name in ["One Player", "A different player"] {
                let value = Some(name.to_owned());
                match &mut p.engine {
                    Engine::PaperToy { audio, .. } => audio.audio_app = value,
                    Engine::Pipes { audio_app, .. } => *audio_app = value,
                    Engine::Drop { settings } => settings.audio_app = value,
                    _ => unreachable!(),
                }
                p.validate().unwrap();
                assert!(seen.insert(identity(9, &p).to_string()));
                assert_ne!(identity(9, &p), identity(9, &original));
            }
            if let Engine::Drop { .. } = p.engine {
                let edit = |apply: fn(&mut store::DropSettings)| {
                    let mut next = p.clone();
                    let Engine::Drop { settings } = &mut next.engine else {
                        unreachable!()
                    };
                    apply(settings);
                    next.validate().unwrap();
                    identity(9, &next).to_string()
                };
                assert!(seen.insert(edit(|s| s.speed = 0.25)));
                assert!(seen.insert(edit(|s| s.hardcut = DropHardcut::Soft)));
                assert!(seen.insert(edit(|s| s.preset = DropPreset::Milk2 {
                    path: "/pair.milk2".into(),
                    override_blend: false,
                    override_weight: false,
                })));
                assert!(seen.insert(edit(|s| s.preset = DropPreset::Milk2 {
                    path: "/pair.milk2".into(),
                    override_blend: true,
                    override_weight: false,
                })));
            }
        }
    }
    #[test]
    fn round_two_fields_extend_recovery_identity_without_changing_default_bytes() {
        use papertoy_profile_store::{Engine, PipesCamera, PipesFinish};
        let drop = crate::drop::fixture();
        let pipes = crate::pipes::fixture();
        let mut hashes = std::collections::BTreeSet::new();
        for (profile, n) in [(&drop, 2), (&pipes, 3)] {
            assert!(hashes.insert(identity(7, profile).to_string()));
            for i in 0..n {
                let mut changed = profile.clone();
                match &mut changed.engine {
                    Engine::Drop { settings } if i == 0 => {
                        settings.vignette = 0.5.try_into().unwrap()
                    }
                    Engine::Drop { settings } => settings.chromatic = 0.5.try_into().unwrap(),
                    Engine::Pipes { camera, .. } if i == 0 => *camera = PipesCamera::Orbit,
                    Engine::Pipes { finish, .. } if i == 1 => *finish = PipesFinish::Metallic,
                    Engine::Pipes { audio, .. } => *audio = AudioMode::Microphone,
                    _ => unreachable!(),
                }
                assert!(hashes.insert(identity(7, &changed).to_string()));
            }
        }
    }

    #[test]
    fn legacy_hashes_with_and_without_controls() {
        // Captured from the original v1 identity before introducing Engine.
        let mut p = glsl(AudioMode::SystemPlayback);
        assert_eq!(
            identity(7, &p).to_string(),
            "36e033127ccca9daca59a5efa8016a17b72efbb61a7142f0d65bcdcba4415220"
        );
        let Engine::PaperToy { audio, .. } = &mut p.engine else {
            panic!()
        };
        audio.controls.time_reactive = true;
        assert_eq!(
            identity(7, &p).to_string(),
            "7505025779a4e43f0844dcb53581fab7c259814ee344c0d828dd6f21b8e6da78"
        );
    }
    #[test]
    fn modern_hashes() {
        let expected = [
            "582ccb03ac625b75bb3d1e0acf3e59bc826277600c069cf05608160c78ba61ba",
            "89033aec49017fb611a09ecd63d95ff2f6afe67750d9d1784aa0b281341c64d4",
            "18a21875092cc157494ec311b25f4711a8ffefd341ce2b5b471f4554a9819282",
            "a17e2e7694b2f807bea7476e7a4b0cdeb282eabad20bad2224b5968c76774d41",
        ];
        for (p, golden) in modern().into_iter().zip(expected) {
            assert_eq!(identity(7, &p).to_string(), golden);
            assert_ne!(identity(8, &p), identity(7, &p));
        }
    }
    #[test]
    fn milkdrop_recovery_hash_golden_vectors() {
        use store::DropPreset;
        let starter_b = Some("07-kaleido-lotus.milk");
        for (preset, deck_b, deck_b_bundled, golden) in [
            (
                DropPreset::Bundled {},
                None,
                None,
                "9f2f3840683fe51f57981713f3cc5f50ea558c0aee3f4beb773da7094975abf8",
            ),
            (
                DropPreset::File {
                    path: "/old.milk".into(),
                },
                Some("/old-b.milk"),
                None,
                "3867f850d9bae08bb8a42cfb3b75dd655a61be84fa1bf6fd746cf72f64a07345",
            ),
            (
                DropPreset::Directory {
                    path: "/old-dir".into(),
                },
                None,
                None,
                "01415904e6eb4c81e54e69976e833cdbe024cb2de48ea363d6592b3d28b759ea",
            ),
            (
                DropPreset::BundledPreset {
                    name: "10-aurora-warp.milk".into(),
                },
                None,
                starter_b,
                "d880a075921e486fc51bef1fda710c298b121371b769a5ad39f7e7edf66b51f6",
            ),
            (
                DropPreset::Mashup {
                    seed: u64::MAX,
                    dir: None,
                },
                None,
                starter_b,
                "cfa6ae9ac1773187fa03b459a85baec36c1270a80ac4fb3b4eb9e17143dffb20",
            ),
            (
                DropPreset::Mashup {
                    seed: u64::MAX,
                    dir: Some("/media/presets".into()),
                },
                None,
                starter_b,
                "867fb8eb505921cca8fff9529b699389fec647b935bd2f3ad534ab480350823f",
            ),
        ] {
            let mut profile = crate::drop::fixture();
            let Engine::Drop { settings } = &mut profile.engine else {
                unreachable!()
            };
            settings.preset = preset;
            settings.deck_b = deck_b.map(str::to_owned);
            settings.deck_b_bundled = deck_b_bundled.map(str::to_owned);
            profile.validate().unwrap();
            assert_eq!(identity(7, &profile).to_string(), golden);
        }
    }

    #[test]
    fn mashup_dna_identity_is_ordered_and_includes_all_four_slots() {
        let make = |slots: [&str; 4]| {
            let mut profile = crate::drop::fixture();
            let Engine::Drop { settings } = &mut profile.engine else {
                unreachable!()
            };
            let [motion, overlays, warp, comp] = slots.map(str::to_owned);
            settings.preset = store::DropPreset::MashupSlots {
                motion,
                overlays,
                warp,
                comp,
            };
            identity(7, &profile)
        };
        let slots = ["motion.milk", "overlays.milk", "warp.milk", "comp.milk"];
        let hash = make(slots);
        assert_ne!(hash, identity(7, &crate::drop::fixture()));
        for i in 0..4 {
            let mut edited = slots;
            edited[i] = "other.milk";
            assert_ne!(hash, make(edited));
            let mut swapped = slots;
            swapped.swap(i, (i + 1) % 4);
            assert_ne!(hash, make(swapped));
        }
    }

    #[test]
    fn modern_audio_hashes_distinguish_every_combination() {
        use papertoy_profile_store::AudioVisualStyle;
        let mut hashes = std::collections::HashSet::new();
        for mut p in [glsl(AudioMode::Microphone), modern()[0].clone()] {
            for (_, recipe) in crate::audio_preferences::RECIPES {
                for visual_style in [
                    AudioVisualStyle::Blend,
                    AudioVisualStyle::Pulse,
                    AudioVisualStyle::Drift,
                    AudioVisualStyle::Strobe,
                    AudioVisualStyle::Heat,
                    AudioVisualStyle::Aurora,
                    AudioVisualStyle::Liquid,
                    AudioVisualStyle::Prism,
                    AudioVisualStyle::Vortex,
                ] {
                    for bind_audio_channel0 in [false, true] {
                        let Engine::PaperToy { audio, .. } = &mut p.engine else {
                            panic!()
                        };
                        audio.recipe = recipe;
                        audio.controls.visual_reactive = true;
                        audio.controls.visual_style = visual_style;
                        audio.controls.bind_audio_channel0 = bind_audio_channel0;
                        p.validate().unwrap();
                        assert!(hashes.insert(identity(7, &p)));
                    }
                }
            }
        }
        assert_eq!(hashes.len(), 612);
    }

    #[test]
    fn new_joints_do_not_alias_legacy_joints_in_recovery() {
        let mut profile = crate::pipes::fixture();
        let hashes: std::collections::HashSet<_> = [
            PipesJoints::Classic,
            PipesJoints::Mixed,
            PipesJoints::Teapot,
            PipesJoints::Crystal,
        ]
        .into_iter()
        .map(|value| {
            let Engine::Pipes { joints, .. } = &mut profile.engine else {
                unreachable!()
            };
            *joints = value;
            identity(7, &profile)
        })
        .collect();
        assert_eq!(hashes.len(), 4);
    }

    #[test]
    fn pipes_geometry_fields_independently_extend_recovery_identity() {
        let base = crate::pipes::fixture();
        let mut hashes = std::collections::HashSet::new();
        for motion in [false, true] {
            for thickness in [false, true] {
                for lighting in [false, true] {
                    let mut profile = base.clone();
                    let Engine::Pipes {
                        camera_speed,
                        radius,
                        glow,
                        ..
                    } = &mut profile.engine
                    else {
                        unreachable!()
                    };
                    if motion {
                        *camera_speed = 1.25.try_into().unwrap();
                    }
                    if thickness {
                        *radius = 1.25.try_into().unwrap();
                    }
                    *glow = lighting;
                    assert!(hashes.insert(identity(7, &profile)));
                }
            }
        }
        assert_eq!(hashes.len(), 8);
    }

    #[test]
    fn v3_wallpaper_hash_golden_vectors() {
        let [bundle, _, _, pipes] = modern();
        let independent = SavedProfile::for_save(
            9,
            WallpaperProfile::Independent {
                assignments: [
                    (
                        "DP-10".into(),
                        store::Assignment {
                            render: bundle.render,
                            engine: bundle.engine,
                        },
                    ),
                    (
                        "HDMI-A-1".into(),
                        store::Assignment {
                            render: pipes.render,
                            engine: pipes.engine,
                        },
                    ),
                ]
                .into(),
                overrides: [(
                    "HDMI-A-1".into(),
                    RenderPreferences {
                        fps_cap: Some(57),
                        ..Default::default()
                    },
                )]
                .into(),
            },
            None,
        );
        let mut shared = glsl(AudioMode::Off);
        shared.selected_output = DisplayTarget::All;
        let shared =
            SavedProfile::for_save(10, WallpaperProfile::Shared(shared), Some(&independent));
        assert!(independent.is_v3() && shared.is_v3());
        assert_eq!(
            [
                wallpaper_identity(&independent).to_string(),
                wallpaper_identity(&shared).to_string()
            ],
            [
                "d55399feea4390a24be74c8385d1779818340a578e46af5ce2271d71b6040a35",
                "4cc82aa9348d911c13f52ee12d8d3e45911dbf4fff9173f93e16ee63a95eb26c",
            ]
        );
    }

    #[test]
    fn interrupted_saves_across_versions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = File::open(root).unwrap();
        let legacy = glsl(AudioMode::SystemPlayback);
        store::save_confirmed(root, None, &legacy).unwrap();
        for p in modern().into_iter().flat_map(|p| [p, legacy.clone()]) {
            let prior = store::load(root).unwrap();
            Intent::new(prior.as_ref(), &p)
                .unwrap()
                .publish(&dir)
                .unwrap();
            let bytes = fs::read(root.join(".playback-recovery")).unwrap();
            assert_eq!(bytes.len(), 73);
            assert_eq!(&bytes[..9], b"RPINT1\0\0\x01");
            read(&dir).unwrap().unwrap().check(prior.as_ref()).unwrap();
            store::save_confirmed(root, prior.as_ref(), &p).unwrap();
            let mut visible = store::load(root).unwrap().unwrap();
            let intent = read(&dir).unwrap().unwrap();
            intent.check(Some(&visible)).unwrap();
            visible.profile.single_mut().unwrap().render.fps_cap = Some(31);
            assert!(intent.check(Some(&visible)).is_err());
            intent.retire(&dir).unwrap();
            assert!(read(&dir).unwrap().is_none());
        }
    }
    #[test]
    fn unsupported_engines_never_reach_renderer() {
        for p in modern()
            .into_iter()
            .filter(|p| matches!(p.engine, store::Engine::Pipes { .. }))
        {
            assert_eq!(
                crate::wire::launch_args(&p).unwrap_err().to_string(),
                crate::wire::UNSUPPORTED
            );
        }
    }

    #[test]
    fn paperx_round9_hash_extends_historical_bytes_only_when_needed() {
        let fixed = crate::paperx::fixture("bsod");
        // The pre-Round-9 byte layout for the default PaperX witness at revision 7.
        let golden = blake3::hash(
            concat!(
                "RunePaper playback intent v2\0",
                "\x07\0\0\0\0\0\0\0",
                "\x03",
                "\x04\0\0\0\0\0\0\0bsod",
                "\x1e\0\0\0",
                "\0\0\x40\x3f",
                "\0",
                "\0\0",
                "\0\0\0\0\0\0\0\0",
            )
            .as_bytes(),
        );
        assert_eq!(identity(7, &fixed), golden);
        let mut hashes = std::collections::HashSet::from([golden]);
        for edit in [
            (|s: &mut store::PaperXSettings| s.audio_mode = AudioMode::Microphone)
                as fn(&mut store::PaperXSettings),
            |s| s.audio_mode = AudioMode::SystemPlayback,
            |s| {
                s.audio_mode = AudioMode::SystemPlayback;
                s.audio_app = Some("Player".into());
            },
            |s| s.beat_pulse = 0.5,
            |s| s.beat_glow = 0.5,
            |s| s.vignette = 0.5,
            |s| s.beat_clock.enabled = true,
        ] {
            let mut next = fixed.clone();
            let Engine::PaperX { settings } = &mut next.engine else {
                unreachable!()
            };
            edit(settings);
            next.validate().unwrap();
            assert!(hashes.insert(identity(7, &next)));
        }
    }

    #[test]
    fn paperx_rotation_changes_recovery_identity() {
        use store::{PaperXCategory, PaperXRotation};
        let fixed = crate::paperx::fixture("bsod");
        let mut profile = fixed.clone();
        let tune = |p: &mut ConfirmedProfile, rotation, category, exclusions| {
            let Engine::PaperX { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.rotation = rotation;
            settings.category = category;
            settings.excluded_hacks = exclusions;
        };
        let mut hashes = std::collections::HashSet::from([identity(7, &fixed)]);
        for (rotation, category, exclusions) in [
            (
                PaperXRotation::IntervalSeconds(5),
                PaperXCategory::All,
                vec![],
            ),
            (
                PaperXRotation::IntervalSeconds(6),
                PaperXCategory::All,
                vec![],
            ),
            (
                PaperXRotation::BeatBars {
                    bars: 5,
                    port: 41920,
                },
                PaperXCategory::All,
                vec![],
            ),
            (
                PaperXRotation::BeatBars {
                    bars: 5,
                    port: 41921,
                },
                PaperXCategory::All,
                vec![],
            ),
            (
                PaperXRotation::BeatBars {
                    bars: 5,
                    port: 41921,
                },
                PaperXCategory::OnlyGl,
                vec![],
            ),
            (
                PaperXRotation::BeatBars {
                    bars: 5,
                    port: 41921,
                },
                PaperXCategory::OnlyGl,
                vec!["glmatrix".into()],
            ),
        ] {
            tune(&mut profile, rotation, category, exclusions);
            assert!(hashes.insert(identity(7, &profile)));
        }
    }

    #[test]
    fn r7_nondefault_values_extend_recovery_identities() {
        let mut hashes = std::collections::HashSet::new();
        let mut pipes = crate::pipes::fixture();
        for intensity in [0., 0.5, 2.] {
            let Engine::Pipes { pulse, .. } = &mut pipes.engine else {
                unreachable!()
            };
            *pulse = intensity.try_into().unwrap();
            assert!(hashes.insert(identity(7, &pipes)));
        }
        let mut x = crate::paperx::fixture("bsod");
        for ms in [0, 450, 2000] {
            let Engine::PaperX { settings } = &mut x.engine else {
                unreachable!()
            };
            settings.transition_ms = ms;
            assert!(hashes.insert(identity(7, &x)));
        }
        let mut drop = crate::drop::fixture();
        for cycle in [
            store::DropCycle::Legacy,
            store::DropCycle::Seconds(5),
            store::DropCycle::Seconds(6),
            store::DropCycle::Bars(5),
        ] {
            let Engine::Drop { settings } = &mut drop.engine else {
                unreachable!()
            };
            settings.cycle = cycle;
            settings.beat_clock.enabled = true;
            assert!(hashes.insert(identity(7, &drop)));
        }
    }

    #[test]
    fn new_engine_recovery_golden_vectors() {
        use store::{AudioVisualStyle, DropBlend, DropMirror};
        let mut hashes = Vec::new();
        for (recipe, style) in [
            (AudioRecipe::PrismBloom, AudioVisualStyle::Aurora),
            (AudioRecipe::BassRipple, AudioVisualStyle::Liquid),
            (AudioRecipe::KaleidoPulse, AudioVisualStyle::Aurora),
        ] {
            let mut p = glsl(AudioMode::SystemPlayback);
            let Engine::PaperToy { audio, .. } = &mut p.engine else {
                unreachable!()
            };
            audio.recipe = recipe;
            audio.controls.recipe_strength_percent = recipe.new_recipe_strength().unwrap();
            audio.controls.visual_reactive = true;
            audio.controls.visual_style = style;
            p.validate().unwrap();
            hashes.push(identity(7, &p).to_string());
        }
        for (blend, mirror) in [
            (DropBlend::RadialSplit, DropMirror::Horizontal),
            (DropBlend::BeatCrossfade, DropMirror::Vertical),
            (DropBlend::SpiralWipe, DropMirror::Quad),
        ] {
            let mut p = crate::drop::fixture();
            let Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.blend_mode = blend;
            settings.bloom = 0.5.try_into().unwrap();
            settings.mirror = mirror;
            p.validate().unwrap();
            hashes.push(identity(7, &p).to_string());
        }
        for theme in [
            PipesTheme::Everforest,
            PipesTheme::Cyber,
            PipesTheme::Copper,
            PipesTheme::Mono,
        ] {
            let mut p = modern()[3].clone();
            p.engine = Engine::Pipes {
                theme,
                joints: PipesJoints::Mixed,
                seed: Some(u64::MAX),
                speed: Some(2.5.try_into().unwrap()),
                pipe_count: Some(4),
                camera: Default::default(),
                finish: Default::default(),
                wireframe: false,
                glow: false,
                pulse: Default::default(),
                camera_speed: store::DropNumber::one(),
                radius: store::DropNumber::one(),
                audio: Default::default(),
                audio_app: None,
                beat_clock: Default::default(),
            };
            p.validate().unwrap();
            hashes.push(identity(7, &p).to_string());
        }
        assert_eq!(
            hashes,
            [
                "0d1c3967a528138cc2b95382d6006817be7e594cab9e91a7e3875fc69ec0cc32",
                "c4b4d220e24e17894eb1bb69e22dca1420711415d5fde5884998edf23bfa961b",
                "41c6508710e65a7e64572ed6cca1ebf7eb371e9cd9dcd9a8bf2086ea4e17ddb0",
                "c93a982d111d9d336b0ac069e9aa93fc9bbf6e446cfb9611bbef6b0287b069af",
                "705fa4b52628ec9a414a4f8bb0f5654eb09ad1ed855bebdf21a101a81ec7c00e",
                "e0075d8b63d99d56c2d60c5ae1d61a1d8b8c29f9ce836d37f931d38f65ad2243",
                "3d12ab55f873d93e60c22b1e1aa9744e0ca8dc562abf9bb96aabed54849ccab9",
                "1b87d526fe7f9595dd1bf6e2ac04ddc3ae99a0431c6ab1a293e889ecd3231945",
                "9002b109835826044436a6d2b9e45b26aeeef34b5d989af62f3689f370f200bc",
                "e8a25f2bf847ab116d87afd8c2c2409b3efcbb3d7136bb7b1507c0dc3954144d",
            ]
        );
    }
}
