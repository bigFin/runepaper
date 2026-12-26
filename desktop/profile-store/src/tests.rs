use super::*;

#[test]
fn audio_app_validates_the_exact_literal_and_only_desktop_capture() {
    for value in ["Player One", "-literal", &"é".repeat(64)] {
        assert!(validate_audio_app(AudioMode::SystemPlayback, Some(value)).is_ok());
        for mode in [
            AudioMode::Off,
            AudioMode::Microphone,
            AudioMode::SystemAndMicrophone,
        ] {
            assert!(validate_audio_app(mode, Some(value)).is_err());
            assert!(validate_audio_app(mode, None).is_ok());
        }
    }
    for value in [
        "",
        "  ",
        "a\0b",
        "a\rb",
        "a\nb",
        "a\u{7f}",
        "\u{85}name",
        "name\u{85}",
        &"é".repeat(65),
    ] {
        assert!(
            validate_audio_app(AudioMode::SystemPlayback, Some(value)).is_err(),
            "{value:?}"
        );
    }
}

#[test]
fn audio_app_round_trips_and_never_bypasses_v1_or_single_monitor_audio_rules() {
    let root = tempdir().unwrap();
    let mut toy = profile("exact\r\n");
    toy.selected_output = DisplayTarget::All;
    audio(&mut toy).mode = AudioMode::SystemPlayback;
    assert!(toy.to_v1().is_some());
    audio(&mut toy).audio_app = Some("Music Player".into());
    assert!(toy.to_v1().is_none());
    let revision = save_confirmed(root.path(), None, &toy).unwrap();
    assert_eq!(revision, 1);
    assert_eq!(
        load(root.path()).unwrap().unwrap().profile.single(),
        Some(&toy)
    );
    let WallpaperProfile::Independent {
        mut assignments,
        overrides,
    } = independent_fixture()
    else {
        unreachable!()
    };
    let Engine::Pipes {
        audio, audio_app, ..
    } = &mut assignments.get_mut("DP.2").unwrap().engine
    else {
        unreachable!()
    };
    *audio = AudioMode::SystemPlayback;
    *audio_app = Some("Browser".into());
    let Engine::Drop { settings } = &mut assignments.get_mut("all").unwrap().engine else {
        unreachable!()
    };
    settings.audio = AudioMode::SystemPlayback;
    settings.audio_app = Some("Another app".into());
    let mut wall = WallpaperProfile::Independent {
        assignments,
        overrides,
    };
    assert!(wall.validate().is_err());
    let WallpaperProfile::Independent { assignments, .. } = &mut wall else {
        unreachable!()
    };
    assignments.get_mut("DP-1").unwrap().engine.disable_audio();
    let drop = &mut assignments.get_mut("all").unwrap().engine;
    drop.disable_audio();
    assert!(drop.audio_app().is_none());
    wall.validate().unwrap();
    let raw = toml::to_string(&wall).unwrap();
    assert!(raw.contains("audio_app = \"Browser\""));
    assert_eq!(toml::from_str::<WallpaperProfile>(&raw).unwrap(), wall);
}

#[test]
fn round8_drop_validates_milk2_motion_and_omits_legacy_defaults() {
    let defaults = DropSettings::default();
    let old = toml::to_string(&defaults).unwrap();
    for key in ["speed", "hardcut", "audio_app"] {
        assert!(!old.contains(key));
    }
    assert_eq!(toml::from_str::<DropSettings>(&old).unwrap(), defaults);

    let mut s = DropSettings {
        preset: DropPreset::Milk2 {
            path: "/missing pair.MILK2".into(),
            override_blend: true,
            override_weight: false,
        },
        speed: 0.25,
        audio: AudioMode::SystemPlayback,
        audio_app: Some("Music Player".into()),
        ..Default::default()
    };
    assert!(s.can_export_milk2() && s.validate().is_ok());
    assert_eq!(
        toml::from_str::<DropSettings>(&toml::to_string(&s).unwrap()).unwrap(),
        s
    );
    let file = s.preset.clone();
    for path in ["relative.milk2", "/wrong.milk", "/newline\n.milk2"] {
        s.preset = DropPreset::Milk2 {
            path: path.into(),
            override_blend: false,
            override_weight: false,
        };
        assert!(s.validate().is_err());
    }
    s.preset = file;
    s.deck_b = Some("/another.milk".into());
    assert!(s.validate().is_err());
    s.deck_b = None;
    s.cycle = DropCycle::Seconds(15);
    assert!(s.validate().is_err());
    s.cycle = DropCycle::Legacy;
    s.hardcut = DropHardcut::Punchy;
    assert!(s.validate().is_err());
    s.preset = DropPreset::Bundled {};
    assert!(s.validate().is_ok());
    for speed in [f32::NAN, f32::INFINITY, 0.24, 3.01] {
        s.speed = speed;
        assert!(s.validate().is_err());
    }
    s.speed = 3.0;
    s.audio = AudioMode::Off;
    s.audio_app = None;
    assert!(s.validate().is_err());
    s.beat_clock.enabled = true;
    assert!(s.validate().is_ok());
}

#[test]
fn v3_playlists_are_optional_clamped_and_preserved_across_wallpaper_saves() {
    let root = tempdir().unwrap();
    let wallpaper = independent_fixture();
    save_wallpaper(root.path(), None, &wallpaper).unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    let original = fs::read_to_string(&path).unwrap();
    assert!(!original.contains("[playlist]"));
    assert_eq!(load(root.path()).unwrap().unwrap().playlist, None);
    for (input, expected) in [
        ("", Playlist::default()),
        (
            "enabled = true\nsource = 'scenes'\ninterval_minutes = 9000",
            Playlist {
                enabled: true,
                source: PlaylistSource::Scenes,
                interval_minutes: 1440,
            },
        ),
        (
            "interval_minutes = -2",
            Playlist {
                interval_minutes: 1,
                ..Playlist::default()
            },
        ),
    ] {
        fs::write(&path, format!("{original}\n[playlist]\n{input}\n")).unwrap();
        let observed = load(root.path()).unwrap().unwrap();
        assert_eq!(observed.profile, wallpaper);
        assert_eq!(observed.playlist, Some(expected));
        let mut shared = profile("new shader");
        shared.selected_output = DisplayTarget::All;
        let shared = WallpaperProfile::Shared(shared);
        let rev = save_wallpaper(root.path(), Some(&observed), &shared).unwrap();
        let next = load(root.path()).unwrap().unwrap();
        assert_eq!(next, SavedProfile::for_save(rev, shared, Some(&observed)));
        assert_eq!(next.playlist, Some(expected));
    }
}

fn independent_fixture() -> WallpaperProfile {
    WallpaperProfile::Independent {
        assignments: BTreeMap::from([
            (
                "DP-1".into(),
                Assignment {
                    render: RenderPreferences {
                        fps_cap: Some(31),
                        ..Default::default()
                    },
                    engine: profile("exact\r\n").engine,
                },
            ),
            (
                "DP.2".into(),
                Assignment {
                    render: Default::default(),
                    engine: Engine::Pipes {
                        theme: PipesTheme::Jade,
                        speed: None,
                        pipe_count: None,
                        camera: Default::default(),
                        finish: Default::default(),
                        wireframe: false,
                        glow: false,
                        pulse: Default::default(),
                        camera_speed: DropNumber::one(),
                        radius: DropNumber::one(),
                        audio: Default::default(),
                        audio_app: None,
                        beat_clock: Default::default(),
                        joints: PipesJoints::Mixed,
                        seed: Some(u64::MAX),
                    },
                },
            ),
            (
                "all".into(),
                Assignment {
                    render: Default::default(),
                    engine: Engine::Drop {
                        settings: DropSettings::default(),
                    },
                },
            ),
        ]),
        overrides: BTreeMap::from([(
            "DP-1".into(),
            RenderPreferences {
                fps_cap: Some(55),
                ..Default::default()
            },
        )]),
    }
}

#[test]
fn v3_round_trip_retains_editor_overrides_and_literal_all() {
    let root = tempdir().unwrap();
    let p = independent_fixture();
    assert_eq!(save_wallpaper(root.path(), None, &p).unwrap(), 1);
    let file = root.path().join(PROFILE_FILENAME);
    let bytes = fs::read_to_string(&file).unwrap();
    let toml: toml::Value = toml::from_str(&bytes).unwrap();
    assert_eq!(toml["version"].as_integer(), Some(3));
    assert_eq!(toml["last_confirmed"]["mode"].as_str(), Some("independent"));
    assert_eq!(
        toml["last_confirmed"]["assignments"]["DP.2"]["engine"]["kind"].as_str(),
        Some("pipes")
    );
    let observed = load(root.path()).unwrap().unwrap();
    assert_eq!(observed.profile, p);
    assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
    let WallpaperProfile::Independent {
        assignments,
        overrides,
    } = observed.profile
    else {
        panic!()
    };
    let projected = assignments["DP-1"].launch("DP-1");
    assert_eq!(projected.render.fps_cap, Some(31));
    assert!(projected.overrides.is_empty());
    assert_eq!(overrides["DP-1"].fps_cap, Some(55));
    assert_eq!(
        assignments["all"].launch("all").selected_output,
        DisplayTarget::Named("all".into())
    );
}

#[test]
fn paperx_defaults_and_toml_round_trip() {
    let default = Engine::PaperX {
        settings: PaperXSettings::default(),
    };
    assert_eq!(
        toml::from_str::<Engine>("kind = 'paperx'").unwrap(),
        default
    );
    let settings = PaperXSettings {
        hack: "bsod".into(),
        fps: 42,
        render_scale: 0.625.into(),
        ..Default::default()
    };
    let engine = Engine::PaperX { settings };
    let encoded = toml::to_string(&engine).unwrap();
    assert_eq!(toml::from_str::<Engine>(&encoded).unwrap(), engine);
    assert_eq!(engine.audio_mode(), AudioMode::Off);
    assert!(toml::from_str::<Engine>("kind = 'paperx'\n[settings]\naudio = 'microphone'").is_err());
}

#[test]
fn paperx_round9_defaults_are_omitted_and_new_settings_validate() {
    let historical = "hack = \"glmatrix\"\nfps = 30\nrender_scale = 0.75\n";
    let old: PaperXSettings = toml::from_str(historical).unwrap();
    assert_eq!(toml::to_string(&old).unwrap(), historical);
    let mut styled = PaperXSettings {
        audio_mode: AudioMode::SystemPlayback,
        audio_app: Some("Player".into()),
        beat_pulse: 0.25,
        beat_glow: 0.5,
        vignette: 0.75,
        ..old
    };
    styled.validate().unwrap();
    assert_eq!(
        toml::from_str::<PaperXSettings>(&toml::to_string(&styled).unwrap()).unwrap(),
        styled
    );
    styled.audio_mode = AudioMode::Microphone;
    assert!(styled.validate().is_err());
    styled.audio_app = None;
    styled.validate().unwrap();
    styled.beat_clock.enabled = true;
    assert!(styled.validate().is_err());
    styled.beat_clock.enabled = false;
    styled.rotation = PaperXRotation::BeatBars {
        bars: 4,
        port: 41920,
    };
    assert!(styled.validate().is_err());
    styled.rotation = PaperXRotation::Fixed;
    for bad in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
        styled.vignette = bad;
        assert!(styled.validate().is_err());
    }
}

#[test]
fn paperx_shares_the_single_capture_limit_with_each_engine() {
    let WallpaperProfile::Independent { assignments, .. } = independent_fixture() else {
        unreachable!()
    };
    for mut engine in assignments
        .into_values()
        .map(|a| a.engine)
        .chain([Engine::PaperX {
            settings: Default::default(),
        }])
    {
        match &mut engine {
            Engine::PaperToy { audio, .. } => audio.mode = AudioMode::SystemPlayback,
            Engine::Pipes { audio, .. } => *audio = AudioMode::SystemPlayback,
            Engine::Drop { settings } => settings.audio = AudioMode::SystemPlayback,
            Engine::PaperX { settings } => settings.audio_mode = AudioMode::SystemPlayback,
        }
        let mut profile = WallpaperProfile::Independent {
            assignments: BTreeMap::from([
                (
                    "DP-1".into(),
                    Assignment {
                        engine,
                        render: Default::default(),
                    },
                ),
                (
                    "DP-2".into(),
                    Assignment {
                        engine: Engine::PaperX {
                            settings: PaperXSettings {
                                audio_mode: AudioMode::Microphone,
                                ..Default::default()
                            },
                        },
                        render: Default::default(),
                    },
                ),
            ]),
            overrides: Default::default(),
        };
        assert_eq!(
            profile.validate(),
            Err("Only one monitor can capture audio.")
        );
        let WallpaperProfile::Independent { assignments, .. } = &mut profile else {
            unreachable!()
        };
        assignments.get_mut("DP-2").unwrap().engine.disable_audio();
        profile.validate().unwrap();
    }
}

#[test]
fn paperx_clamps_numeric_settings_and_rejects_invalid_hack_ids() {
    for (raw, expected_fps, expected_scale) in [
        ("fps = -4\nrender_scale = 0.0", 1, 0.25),
        ("fps = 1844674407\nrender_scale = 1.75", 60, 1.),
        ("fps = 0\nrender_scale = nan", 1, 0.75),
        ("render_scale = -inf", 30, 0.25),
    ] {
        let settings: PaperXSettings = toml::from_str(raw).unwrap();
        assert_eq!(settings.fps, expected_fps);
        assert_eq!(f32::from(settings.render_scale), expected_scale);
        assert!(settings.validate().is_ok());
    }
    for id in [
        "",
        "../bsod",
        "-flag",
        "glmatrix\n",
        "two words",
        "GLMatrix",
        "hack\0",
    ] {
        assert!(!valid_paperx_hack(id));
    }
}

#[test]
fn paperx_rotation_round_trips_in_v3_and_validates_cli_bounds() {
    for rotation in [
        PaperXRotation::IntervalSeconds(5),
        PaperXRotation::BeatBars {
            bars: 64,
            port: 65535,
        },
    ] {
        let dir = tempdir().unwrap();
        let mut profile = profile("fixture");
        profile.engine = Engine::PaperX {
            settings: PaperXSettings {
                rotation,
                category: PaperXCategory::OnlyGl,
                excluded_hacks: vec!["glmatrix".into(), "xmatrix".into()],
                ..Default::default()
            },
        };
        let wallpaper = WallpaperProfile::from(profile);
        save_wallpaper(dir.path(), None, &wallpaper).unwrap();
        assert_eq!(load(dir.path()).unwrap().unwrap().profile, wallpaper);
    }
    for rotation in [
        PaperXRotation::IntervalSeconds(4),
        PaperXRotation::IntervalSeconds(86_401),
        PaperXRotation::BeatBars {
            bars: 0,
            port: 41920,
        },
        PaperXRotation::BeatBars {
            bars: 65,
            port: 41920,
        },
        PaperXRotation::BeatBars {
            bars: 4,
            port: 1023,
        },
    ] {
        assert!(
            PaperXSettings {
                rotation,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
    for ids in [
        vec!["bsod", "x,flag"],
        vec!["bsod", "bsod"],
        vec!["-flag"],
        vec![""],
    ] {
        assert!(
            PaperXSettings {
                excluded_hacks: ids.into_iter().map(str::to_owned).collect(),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
}

#[test]
fn paperx_bar_port_collides_with_each_engine_but_releases_when_disabled() {
    let WallpaperProfile::Independent { assignments, .. } = independent_fixture() else {
        unreachable!()
    };
    let new_paperx = || Engine::PaperX {
        settings: PaperXSettings {
            rotation: PaperXRotation::BeatBars {
                bars: 4,
                port: 41920,
            },
            ..Default::default()
        },
    };
    for mut engine in assignments
        .values()
        .map(|a| a.engine.clone())
        .chain([new_paperx()])
    {
        let clock = match &mut engine {
            Engine::PaperToy { audio, .. } => Some(&mut audio.beat_clock),
            Engine::Pipes { beat_clock, .. } => Some(beat_clock),
            Engine::Drop { settings } => Some(&mut settings.beat_clock),
            Engine::PaperX { .. } => None,
        };
        if let Some(clock) = clock {
            clock.enabled = true;
        }
        let mut paperx = new_paperx();
        assert!(!paperx.uses_audio());
        let wall = |paperx| WallpaperProfile::Independent {
            assignments: BTreeMap::from([
                (
                    "DP-1".into(),
                    Assignment {
                        engine: engine.clone(),
                        render: Default::default(),
                    },
                ),
                (
                    "DP-2".into(),
                    Assignment {
                        engine: paperx,
                        render: Default::default(),
                    },
                ),
            ]),
            overrides: Default::default(),
        };
        assert!(
            wall(paperx.clone())
                .validate()
                .unwrap_err()
                .contains("unique across monitors")
        );
        paperx.disable_beat_clock();
        assert_eq!(paperx.beat_clock_port(), None);
        wall(paperx).validate().unwrap();
    }
}

#[test]
fn paperx_mixes_with_existing_v3_assignments_without_reencoding_them() {
    let root = tempdir().unwrap();
    let mut p = independent_fixture();
    save_wallpaper(root.path(), None, &p).unwrap();
    let before = fs::read_to_string(root.path().join(PROFILE_FILENAME)).unwrap();
    let prior: toml::Value = toml::from_str(&before).unwrap();
    let observed = load(root.path()).unwrap().unwrap();
    let WallpaperProfile::Independent { assignments, .. } = &mut p else {
        panic!()
    };
    assignments.insert(
        "DP-9".into(),
        Assignment {
            render: Default::default(),
            engine: Engine::PaperX {
                settings: PaperXSettings::default(),
            },
        },
    );
    save_wallpaper(root.path(), Some(&observed), &p).unwrap();
    let after: toml::Value =
        toml::from_str(&fs::read_to_string(root.path().join(PROFILE_FILENAME)).unwrap()).unwrap();
    assert_eq!(after["version"].as_integer(), Some(3));
    for (output, assignment) in prior["last_confirmed"]["assignments"].as_table().unwrap() {
        assert_eq!(&after["last_confirmed"]["assignments"][output], assignment);
    }
    assert_eq!(load(root.path()).unwrap().unwrap().profile, p);
}

#[test]
fn v3_rejects_empty_maps_invalid_literals_and_multiple_audio_owners() {
    let root = tempdir().unwrap();
    for connector in ["", " DP-1", "DP-1 ", "-DP-1", "DP=1", "DP,1", "DP\n1"] {
        let mut p = independent_fixture();
        let WallpaperProfile::Independent { assignments, .. } = &mut p else {
            panic!()
        };
        let assignment = assignments.remove("DP-1").unwrap();
        assignments.insert(connector.into(), assignment);
        assert!(
            matches!(
                save_wallpaper(root.path(), None, &p),
                Err(StoreError::InvalidCandidate(_))
            ),
            "{connector:?}"
        );
    }
    let mut p = independent_fixture();
    let WallpaperProfile::Independent { assignments, .. } = &mut p else {
        panic!()
    };
    assignments.clear();
    assert!(preflight(None, &p).is_err());
    let mut p = independent_fixture();
    let WallpaperProfile::Independent { assignments, .. } = &mut p else {
        panic!()
    };
    let Engine::PaperToy { audio, .. } = &mut assignments.get_mut("DP-1").unwrap().engine else {
        panic!()
    };
    audio.mode = AudioMode::SystemPlayback;
    let Engine::Drop { settings } = &mut assignments.get_mut("all").unwrap().engine else {
        panic!()
    };
    settings.audio = AudioMode::Microphone;
    assert!(
        matches!(preflight(None, &p), Err(StoreError::InvalidCandidate(message)) if message.contains("one monitor"))
    );
    assert!(!root.path().join(PROFILE_FILENAME).exists());
}

#[test]
fn v3_preflight_size_and_full_record_cas() {
    let root = tempdir().unwrap();
    let p = independent_fixture();
    save_wallpaper(root.path(), None, &p).unwrap();
    let observed = load(root.path()).unwrap().unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    let mut next = p.clone();
    let WallpaperProfile::Independent { assignments, .. } = &mut next else {
        panic!()
    };
    assignments.get_mut("DP-1").unwrap().render.fps_cap = Some(21);
    let peer = encode(1, &next, Some(&observed)).unwrap();
    fs::write(&path, &peer).unwrap();
    assert!(matches!(
        save_wallpaper(root.path(), Some(&observed), &p),
        Err(StoreError::Conflict {
            expected: Some(1),
            actual: Some(1)
        })
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), peer);
    let mut next = p;
    let WallpaperProfile::Independent { assignments, .. } = &mut next else {
        panic!()
    };
    let mut large = profile("large");
    *source(&mut large) = "x".repeat(MAX_SHADER_SOURCE_BYTES);
    for n in 0..8 {
        assignments.insert(
            format!("HDMI-{n}"),
            Assignment {
                engine: large.engine.clone(),
                render: Default::default(),
            },
        );
    }
    assert!(
        matches!(preflight(Some(&observed), &next), Err(StoreError::InvalidCandidate(message)) if message.contains("8 MiB"))
    );
    assert_eq!(fs::read_to_string(path).unwrap(), peer);
}

#[test]
fn v3_explicit_shared_policy_keeps_schema_and_sparse_overrides() {
    let root = tempdir().unwrap();
    save_wallpaper(root.path(), None, &independent_fixture()).unwrap();
    let prior = load(root.path()).unwrap().unwrap();
    let mut shared = profile("shared");
    shared.selected_output = DisplayTarget::All;
    shared.overrides.insert(
        "DP-1".into(),
        RenderPreferences {
            fps_cap: Some(22),
            ..Default::default()
        },
    );
    save_confirmed(root.path(), Some(&prior), &shared).unwrap();
    let raw = fs::read_to_string(root.path().join(PROFILE_FILENAME)).unwrap();
    assert!(raw.starts_with("version = 3\n"));
    assert!(raw.contains("mode = \"shared\""));
    assert!(!raw.contains("selected_output"));
    assert_eq!(
        load(root.path()).unwrap().unwrap(),
        SavedProfile::for_save(2, shared.into(), Some(&prior))
    );
}
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Command, ExitStatus};
use tempfile::tempdir;

#[test]
fn nondefault_glsl_serializes_exactly_like_the_original_v1_writer() {
    // Frozen output from the pre-Engine save_confirmed, including the final LF.
    const ORIGINAL: &str = r#"version = 1
revision = 1

[last_confirmed]
shader_path = "/shaders/demo.glsl"
shader_source = """
void main() {}
"""
brightness = 42
audio = "system-playback"
recipe = "soft-glow"

[last_confirmed.selected_output]
policy = "all"

[last_confirmed.audio_controls]
time_reactive = true
time_strength_percent = 135
visual_reactive = false
visual_strength_percent = 100
recipe_strength_percent = 31

[last_confirmed.render]
render_scale_percent = 75
fps_cap = 30

[last_confirmed.overrides.DP-1]
fps_cap = 24
"#;
    let old = tempdir().unwrap();
    let new = tempdir().unwrap();
    fs::write(old.path().join(PROFILE_FILENAME), ORIGINAL).unwrap();
    let saved = load(old.path()).unwrap().unwrap();
    assert_eq!(save_wallpaper(new.path(), None, &saved.profile).unwrap(), 1);
    assert_eq!(
        fs::read(new.path().join(PROFILE_FILENAME)).unwrap(),
        ORIGINAL.as_bytes()
    );
}

#[test]
fn explicit_all_policy_and_literal_names_roundtrip_without_migration_writes() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(PROFILE_FILENAME);
    let doc = |target: &str| {
        format!(
            "# keep my comment\nversion = 1\nrevision = 7\n[last_confirmed]\nshader_path = '/shader'\nshader_source = 'exact'\nselected_output = {target}\n"
        )
    };
    for target in ["'DP-1'", "'all'", "'All Displays'", "{ policy = 'all' }"] {
        let original = doc(target);
        fs::write(&path, &original).unwrap();
        let saved = load(dir.path())
            .expect("read named or All Displays")
            .unwrap();
        assert_eq!(saved.revision, 7);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(
            save_wallpaper(dir.path(), Some(&saved), &saved.profile).unwrap(),
            8
        );
        let reread: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let expected: toml::Value = toml::from_str(&original).unwrap();
        assert_eq!(reread["last_confirmed"], expected["last_confirmed"]);
    }
    for invalid in [
        "{}",
        "{ policy = 'any' }",
        "{ policy = 'all', name = 'DP-1' }",
    ] {
        let original = doc(invalid);
        fs::write(&path, &original).unwrap();
        assert!(matches!(
            save_confirmed(dir.path(), None, &profile("new")),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}

#[test]
fn display_preferences_survive_save_and_restore() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(PROFILE_FILENAME);
    let legacy = "version = 1\nrevision = 4\n[last_confirmed]\nshader_path = '/shader'\nshader_source = 'exact'\nselected_output = 'DP-1'\n";
    fs::write(&path, legacy).unwrap();
    assert!(load(dir.path()).unwrap().is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
    let fields = "[last_confirmed.render]\nresolution = [321, 181]\nfps_cap = 8\n";
    fs::write(&path, format!("{legacy}{fields}")).unwrap();
    let restored = load(dir.path())
        .expect("read custom render preferences")
        .unwrap();
    assert_eq!(
        restored
            .profile
            .single()
            .unwrap()
            .render
            .render_scale_percent,
        None
    );
    save_wallpaper(dir.path(), Some(&restored), &restored.profile).unwrap();
    let value: toml::Value = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let want: toml::Value = toml::from_str(fields).unwrap();
    assert_eq!(
        value["last_confirmed"]["render"],
        want["last_confirmed"]["render"]
    );
}

#[test]
fn v1_scale_round_trips_and_rejects_conflicting_or_invalid_sizes() {
    let root = tempdir().unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    let doc = "version = 1\nrevision = 4\n[last_confirmed]\nshader_path = '/shader'\nshader_source = 'exact'\nselected_output = { policy = 'all' }\n[last_confirmed.render]\n";
    for value in ["24", "101", "-1", "0.75", "75\nresolution = [640, 360]"] {
        fs::write(&path, format!("{doc}render_scale_percent = {value}\n")).unwrap();
        assert!(
            matches!(load(root.path()), Err(StoreError::Corrupt(_))),
            "{value}"
        );
    }
    for percent in [25, 50, 75, 100] {
        fs::write(&path, format!("{doc}render_scale_percent = {percent}\n[last_confirmed.overrides.DP-1]\nrender_scale_percent = 63\n")).unwrap();
        let saved = load(root.path()).unwrap().unwrap();
        assert_eq!(
            saved.profile.single().unwrap().render.render_scale_percent,
            Some(percent)
        );
        assert_eq!(
            saved.profile.single().unwrap().overrides["DP-1"].render_scale_percent,
            Some(63)
        );
        save_wallpaper(root.path(), Some(&saved), &saved.profile).unwrap();
        assert_eq!(load(root.path()).unwrap().unwrap().profile, saved.profile);
    }
    fs::write(
        &path,
        format!("{doc}render_scale_percent = 75\nunknown_scale = 50\n"),
    )
    .unwrap();
    assert!(matches!(load(root.path()), Err(StoreError::Corrupt(_))));
}

#[test]
fn playback_roundtrips_but_is_never_inferred_from_an_old_profile() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let path = dir.join(PROFILE_FILENAME);
    let legacy = "version = 1\nrevision = 1\n[last_confirmed]\nshader_path = '/shader'\nshader_source = 'exact'\nselected_output = 'DP-1'\n";
    fs::write(&path, legacy).unwrap();
    assert_eq!(
        load(dir)
            .unwrap()
            .unwrap()
            .profile
            .single()
            .unwrap()
            .legacy_glsl()
            .unwrap()
            .audio,
        AudioMode::Off
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
    fs::write(&path, format!("{legacy}audio = 'system-playback'\n")).unwrap();
    let saved = load(dir).expect("restore playback").unwrap();
    save_wallpaper(dir, Some(&saved), &saved.profile).unwrap();
    assert_eq!(load(dir).unwrap().unwrap().profile, saved.profile);
    let doc: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        doc["last_confirmed"]["audio"].as_str(),
        Some("system-playback")
    );
    let unknown = format!("{legacy}audio = 'microphone'\n");
    fs::write(&path, &unknown).unwrap();
    assert!(matches!(
        save_wallpaper(dir, Some(&saved), &saved.profile),
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(fs::read_to_string(path).unwrap(), unknown);
}

#[test]
fn v1_rejects_v2_only_audio_settings_without_rewriting() {
    let root = tempdir().unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    let legacy = "version = 1\nrevision = 1\n[last_confirmed]\nshader_path = '/shader'\nshader_source = 'exact'\nselected_output = 'DP-1'\naudio = 'system-playback'\n";
    for fields in [
        "recipe = 'pulse-zoom'\n",
        "[last_confirmed.audio_controls]\nvisual_reactive = true\nvisual_style = 'pulse'\n",
        "[last_confirmed.audio_controls]\nbind_audio_channel0 = true\n",
    ] {
        let raw = format!("{legacy}{fields}");
        fs::write(&path, &raw).unwrap();
        assert!(matches!(
            load(root.path()),
            Err(StoreError::Corrupt(reason)) if reason == "unsupported v1 audio settings"
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }
}

#[test]
fn playback_recipe_roundtrips_and_invalid_recipes_require_recovery() {
    let root = tempdir().unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    let doc = "version = 1\nrevision = 3\n[last_confirmed]\nshader_path = '/missing'\nshader_source = 'exact'\nselected_output = 'DP-1'\n";
    let playback = "audio = 'system-playback'\n";
    let glow = "recipe = 'soft-glow'\n";
    fs::write(&path, format!("{doc}{playback}{glow}")).unwrap();
    let saved = load(root.path())
        .expect("supported playback recipe")
        .unwrap();
    save_wallpaper(root.path(), Some(&saved), &saved.profile).unwrap();
    let encoded: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        encoded["last_confirmed"]["recipe"].as_str(),
        Some("soft-glow")
    );
    for suffix in [
        glow.to_owned(),
        format!("{playback}recipe = 'custom.toml'\n"),
    ] {
        let bad = format!("{doc}{suffix}");
        fs::write(&path, &bad).unwrap();
        assert!(matches!(load(root.path()), Err(StoreError::Corrupt(_))));
        assert!(matches!(
            save_wallpaper(root.path(), Some(&saved), &saved.profile),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn sparse_exact_overrides_roundtrip_without_rewriting_on_load() {
    let root = tempdir().unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    let doc = "# keep bytes\nversion = 1\nrevision = 4\n[last_confirmed]\nshader_path = '/shader'\nshader_source = 'exact'\nselected_output = { policy = 'all' }\n[last_confirmed.overrides.'DP-1']\nfps_cap = 8\n[last_confirmed.overrides.'DP-10']\nresolution = [320, 180]\n";
    fs::write(&path, doc).unwrap();
    let saved = load(root.path()).expect("read sparse overrides").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), doc);
    save_wallpaper(root.path(), Some(&saved), &saved.profile).unwrap();
    let after: toml::Value = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let before: toml::Value = toml::from_str(doc).unwrap();
    assert_eq!(before["last_confirmed"], after["last_confirmed"]);
}

fn profile(name: &str) -> ConfirmedProfile {
    ProfileV1 {
        brightness: FULL_BRIGHTNESS,
        shader_path: format!("/shaders/{name}.frag"),
        shader_source: format!("// {name}\nvoid main() {{}}\n"),
        selected_output: DisplayTarget::Named("DP-2".into()),
        audio: AudioMode::Off,
        recipe: AudioRecipe::ShaderOnly,
        audio_controls: Default::default(),
        render: Default::default(),
        overrides: Default::default(),
    }
    .into()
}

fn audio(p: &mut ConfirmedProfile) -> &mut AudioSettings {
    let Engine::PaperToy { audio, .. } = &mut p.engine else {
        panic!()
    };
    audio
}
fn source(p: &mut ConfirmedProfile) -> &mut String {
    let Engine::PaperToy {
        content: PaperToyContent::Glsl { shader_source, .. },
        ..
    } = &mut p.engine
    else {
        panic!()
    };
    shader_source
}

#[test]
fn resolved_audio_round_trip_and_invalid_combinations() {
    let tmp = tempdir().unwrap();
    let mut p = profile("audio");
    save_confirmed(tmp.path(), None, &p).unwrap();
    let path = tmp.path().join(PROFILE_FILENAME);
    assert!(
        !fs::read_to_string(&path)
            .unwrap()
            .contains("audio_controls")
    );
    let old = load(tmp.path()).unwrap().unwrap();
    assert_eq!(
        old.profile
            .single()
            .unwrap()
            .legacy_glsl()
            .unwrap()
            .audio_controls,
        AudioControls::default()
    );
    audio(&mut p).controls.time_strength_percent = 0;
    assert!(p.validate().is_err());
    audio(&mut p).controls.time_reactive = true;
    audio(&mut p).controls.visual_reactive = true;
    assert!(p.validate().is_err());
    audio(&mut p).mode = AudioMode::SystemPlayback;
    audio(&mut p).controls.recipe_strength_percent = 100;
    assert!(p.validate().is_err());
    audio(&mut p).recipe = AudioRecipe::SoftGlow;
    audio(&mut p).controls.visual_strength_percent = 1000;
    save_confirmed(tmp.path(), Some(&old), &p).unwrap();
    assert_eq!(load(tmp.path()).unwrap().unwrap().profile, p);
    let c = audio(&mut p).controls;
    for bad in [
        AudioControls {
            time_strength_percent: 1001,
            ..c
        },
        AudioControls {
            visual_strength_percent: 1001,
            ..c
        },
        AudioControls {
            recipe_strength_percent: 101,
            ..c
        },
    ] {
        audio(&mut p).controls = bad;
        assert!(p.validate().is_err());
    }
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("time_reactive =", "unknown =");
    fs::write(path, text).unwrap();
    assert!(load(tmp.path()).is_err());
}

#[test]
fn modern_audio_round_trips_without_downgrading_or_accepting_inactive_controls() {
    let tmp = tempdir().unwrap();
    let mut p = profile("audio");
    let mut prior = None;
    for (recipe, id) in [
        (AudioRecipe::PulseZoom, "pulse-zoom"),
        (AudioRecipe::HeatShift, "heat-shift"),
        (AudioRecipe::ImpactFlash, "impact-flash"),
        (AudioRecipe::ShockRing, "shock-ring"),
        (AudioRecipe::SoftGlow, "soft-glow"),
        (AudioRecipe::PrismBloom, "prism-bloom"),
        (AudioRecipe::BassRipple, "bass-ripple"),
        (AudioRecipe::KaleidoPulse, "kaleido-pulse"),
        (AudioRecipe::FilmGrain, "film-grain"),
        (AudioRecipe::RadialBlur, "radial-blur"),
    ] {
        for (style, style_id) in [
            (AudioVisualStyle::Blend, None),
            (AudioVisualStyle::Pulse, Some("pulse")),
            (AudioVisualStyle::Drift, Some("drift")),
            (AudioVisualStyle::Strobe, Some("strobe")),
            (AudioVisualStyle::Heat, Some("heat")),
            (AudioVisualStyle::Aurora, Some("aurora")),
            (AudioVisualStyle::Liquid, Some("liquid")),
        ] {
            let audio = audio(&mut p);
            audio.recipe = recipe;
            audio.controls = AudioControls {
                recipe_strength_percent: 0,
                visual_style: style,
                bind_audio_channel0: true,
                ..Default::default()
            };
            audio.mode = AudioMode::Off;
            assert!(audio.controls.validate(audio.mode, recipe).is_err());
            audio.mode = AudioMode::SystemPlayback;
            assert_eq!(
                audio.controls.validate(audio.mode, recipe).is_ok(),
                style_id.is_none()
            );
            audio.controls.visual_reactive = true;
            save_confirmed(tmp.path(), prior.as_ref(), &p).unwrap();
            let text = fs::read_to_string(tmp.path().join(PROFILE_FILENAME)).unwrap();
            assert!(text.starts_with("version = 2\n"));
            assert!(text.contains(&format!("recipe = \"{id}\"")));
            if let Some(style_id) = style_id {
                assert!(text.contains(&format!("visual_style = \"{style_id}\"")));
            } else {
                assert!(!text.contains("visual_style"));
            }
            assert!(text.contains("bind_audio_channel0 = true"));
            prior = load(tmp.path()).unwrap();
            assert_eq!(prior.as_ref().unwrap().profile, p);
        }
    }
    assert!(
        AudioControls {
            bind_audio_channel0: true,
            ..Default::default()
        }
        .validate(AudioMode::Off, AudioRecipe::ShaderOnly)
        .is_err()
    );
}

#[test]
fn brightness_is_optional_validated_and_never_an_override() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let p = dir.join(PROFILE_FILENAME);
    let mut candidate = profile("red");
    save_confirmed(dir, None, &candidate).unwrap();
    let legacy = fs::read_to_string(&p).unwrap();
    assert!(!legacy.contains("brightness"));
    let saved = load(dir).unwrap().unwrap();
    assert_eq!(
        saved
            .profile
            .single()
            .unwrap()
            .legacy_glsl()
            .unwrap()
            .brightness,
        100
    );
    let Engine::PaperToy { brightness, .. } = &mut candidate.engine else {
        panic!()
    };
    *brightness = 101;
    assert!(matches!(
        save_confirmed(dir, Some(&saved), &candidate),
        Err(StoreError::InvalidCandidate(_))
    ));
    assert_eq!(fs::read_to_string(&p).unwrap(), legacy);
    for field in [
        "brightness = -1",
        "brightness = 101",
        "brightness = '50'",
        "brightness = 50.0",
        "[last_confirmed.overrides.DP-2]\nbrightness = 50",
    ] {
        let bytes = format!("{legacy}\n{field}\n");
        fs::write(&p, &bytes).unwrap();
        assert!(matches!(load(dir), Err(StoreError::Corrupt(_))));
        assert_eq!(fs::read_to_string(&p).unwrap(), bytes);
    }
}

#[test]
fn restore_recovers_exact_source_after_origin_is_deleted() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let origin = dir.join("café shader.frag");
    let source = "\n\u{feff}// café 🦀\r\nvoid main() { /* \"\"\" and ''' */ }\r\n";
    fs::write(&origin, source).unwrap();
    let mut candidate = profile("exact");
    let Engine::PaperToy {
        content: PaperToyContent::Glsl { shader_path, .. },
        ..
    } = &mut candidate.engine
    else {
        panic!()
    };
    *shader_path = origin.to_str().unwrap().to_owned();
    *self::source(&mut candidate) = fs::read_to_string(&origin).unwrap();
    fs::write(&origin, "// changed since confirmation").unwrap();
    save_confirmed(dir, None, &candidate).unwrap();
    fs::remove_file(&origin).unwrap();
    let record = load(dir).unwrap().unwrap();
    let restored = record.profile.single().unwrap();
    assert_eq!(
        restored.legacy_glsl().unwrap().shader_source.as_bytes(),
        source.as_bytes()
    );
    assert_eq!(
        restored.legacy_glsl().unwrap().shader_path,
        candidate.legacy_glsl().unwrap().shader_path
    );
}

#[test]
fn source_roundtrips_at_byte_limit_and_across_toml_string_styles() {
    let root = tempdir().unwrap();
    let mut expected = None;
    let at_limit = "é".repeat(MAX_SHADER_SOURCE_BYTES / 2);
    for source in [
        "x",
        "\r\n",
        "\n\n",
        "// tabs\tand \\tabs\r\nvoid main() {}",
        "\r\"'''\"\r",
        at_limit.as_str(),
    ] {
        let mut candidate = profile("exact");
        *self::source(&mut candidate) = source.to_owned();
        save_confirmed(root.path(), expected.as_ref(), &candidate).unwrap();
        let saved = load(root.path()).unwrap().unwrap();
        assert_eq!(
            saved
                .profile
                .single()
                .unwrap()
                .legacy_glsl()
                .unwrap()
                .shader_source
                .as_bytes(),
            source.as_bytes()
        );
        expected = Some(saved);
    }
}

#[test]
fn revision_exhaustion_preserves_readable_profile() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let path = dir.join(PROFILE_FILENAME);
    let bytes = toml::to_string(&DocumentV1 {
        version: 1,
        revision: i64::MAX,
        last_confirmed: profile("old").to_v1().unwrap(),
    })
    .unwrap();
    fs::write(&path, &bytes).unwrap();
    let observed = load(dir).unwrap().unwrap();
    assert_eq!(observed.revision, i64::MAX);
    assert!(matches!(
        save_confirmed(dir, Some(&observed), &profile("late")),
        Err(StoreError::RevisionExhausted)
    ));
    assert_eq!(fs::read(&path).unwrap(), bytes.as_bytes());
}

#[test]
fn stale_session_cannot_replace_newer_confirmation() {
    if let Some(dir) = std::env::var_os(CHILD_DIR) {
        let dir = Path::new(&dir);
        let observed = load(dir).unwrap();
        save_confirmed(dir, observed.as_ref(), &profile("winner")).unwrap();
        std::process::exit(73);
    }
    let root = tempdir().unwrap();
    let dir = root.path();
    // The parent session spans a second process's entire load/confirm/save cycle.
    // The second round is an identical-payload replacement, not just a content change.
    for next in [1, 2] {
        let observed = load(dir).unwrap();
        assert_eq!(
            subprocess(
                "tests::stale_session_cannot_replace_newer_confirmation",
                dir
            )
            .code(),
            Some(73)
        );
        let winner = fs::read(dir.join(PROFILE_FILENAME)).unwrap();
        let err = save_confirmed(dir, observed.as_ref(), &profile("late")).unwrap_err();
        assert!(
            matches!(err, StoreError::Conflict {expected, actual} if expected == observed.as_ref().map(|s| s.revision) && actual == Some(next))
        );
        assert_eq!(fs::read(dir.join(PROFILE_FILENAME)).unwrap(), winner);
        assert_eq!(load(dir).unwrap().unwrap().profile, profile("winner"));
    }
}

#[test]
fn same_revision_conflicts_on_source_bytes_or_settings() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let path = dir.join(PROFILE_FILENAME);
    assert_eq!(save_confirmed(dir, None, &profile("old")).unwrap(), 1);
    let prior = load(dir).unwrap().unwrap();
    let original = fs::read_to_string(&path).unwrap();
    let mut changed_source = prior.profile.single().unwrap().clone();
    source(&mut changed_source).push('\n');
    let mut changed_settings = prior.profile.single().unwrap().clone();
    changed_settings.render.fps_cap = Some(24);
    for changed in [changed_source, changed_settings] {
        let winner = toml::to_string(&DocumentV1 {
            version: 1,
            revision: prior.revision,
            last_confirmed: changed.to_v1().unwrap(),
        })
        .unwrap();
        fs::write(&path, &winner).unwrap();
        assert!(matches!(
            save_confirmed(dir, Some(&prior), &profile("late")),
            Err(StoreError::Conflict {
                expected: Some(1),
                actual: Some(1)
            })
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), winner);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    // Comparing parsed records is not sensitive to TOML spelling or comments.
    fs::write(&path, format!("# same record\n{original}")).unwrap();
    assert_eq!(
        save_wallpaper(dir, Some(&prior), &prior.profile).unwrap(),
        2
    );
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        save_confirmed(dir, Some(&prior), &profile("late")),
        Err(StoreError::Conflict {
            expected: Some(1),
            actual: None
        })
    ));
    assert!(!path.exists());
}

#[test]
fn successful_write_replace_and_reopen() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let path = dir.join(PROFILE_FILENAME);
    assert_eq!(load(dir).unwrap(), None);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    assert_eq!(save_confirmed(dir, None, &profile("old")).unwrap(), 1);
    let prior = load(dir).unwrap().unwrap();
    let mut old_handle = File::open(&path).unwrap();
    let next = profile("café with \"quotes\" and \\ slash");
    assert_eq!(save_confirmed(dir, Some(&prior), &next).unwrap(), 2);
    assert_eq!(
        load(dir).unwrap(),
        Some(SavedProfile::for_save(2, next.into(), Some(&prior)))
    );
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    let mut old = String::new();
    old_handle.read_to_string(&mut old).unwrap();
    assert!(old.contains("/shaders/old.frag")); // rename, not truncate-and-rewrite
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn corrupt_documents_are_preserved_byte_for_byte() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let path = dir.join(PROFILE_FILENAME);
    let valid = "version = 1\nrevision = 1\n[last_confirmed]\nshader_path = '/shader'\nshader_source = 'void main() {}'\nselected_output = 'DP-1'\n";
    for bytes in [
        vec![0xff],
        b"garbage".to_vec(),
        b"[last_confirmed]".to_vec(),
        b"version = 1".to_vec(),
        valid.replace("revision = 1\n", "").into_bytes(),
        valid.replace("revision = 1", "revision = 0").into_bytes(),
        valid.replace("revision = 1", "revision = -1").into_bytes(),
        valid
            .replace("shader_source = 'void main() {}'\n", "")
            .into_bytes(),
        valid
            .replace("void main() {}", &"x".repeat(MAX_SHADER_SOURCE_BYTES + 1))
            .into_bytes(),
        valid.replace("'/shader'", "'relative'").into_bytes(),
        valid.replace("'DP-1'", "''").into_bytes(),
        format!("{valid}future_field = 42").into_bytes(),
        format!("{valid}[last_confirmed.render]\nfps_cap = 0").into_bytes(),
        format!("{valid}[last_confirmed.render]\nresolution = [1]").into_bytes(),
        format!("{valid}[last_confirmed.render]\nresolution = [8192, 8192]").into_bytes(),
        format!("{valid}[last_confirmed.render]\nunknown_option = 1").into_bytes(),
        format!("{valid}\n[future_table]").into_bytes(),
        vec![b' '; MAX_DOCUMENT_BYTES + 1],
    ] {
        fs::write(&path, &bytes).unwrap();
        assert!(matches!(load(dir), Err(StoreError::Corrupt(_))));
        assert!(matches!(
            save_confirmed(dir, None, &profile("next")),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn unsupported_version_wins_over_unknown_payload_and_is_preserved() {
    let root = tempdir().unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    let bytes = b"# do not rewrite\nversion = 4\n[entirely_new]\nalpha = true\n";
    fs::write(&path, bytes).unwrap();
    assert!(matches!(
        load(root.path()),
        Err(StoreError::UnsupportedVersion(4))
    ));
    assert!(matches!(
        save_confirmed(root.path(), None, &profile("next")),
        Err(StoreError::UnsupportedVersion(4))
    ));
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn refuses_a_dangling_profile_symlink() {
    let root = tempdir().unwrap();
    let path = root.path().join(PROFILE_FILENAME);
    symlink("missing", &path).unwrap();
    assert!(matches!(
        save_confirmed(root.path(), None, &profile("next")),
        Err(StoreError::Corrupt(_))
    ));
    assert_eq!(fs::read_link(path).unwrap(), Path::new("missing"));
}

#[test]
fn invalid_or_oversized_candidate_cannot_replace_confirmed() {
    let root = tempdir().unwrap();
    let old = profile("old");
    save_confirmed(root.path(), None, &old).unwrap();
    let prior = load(root.path()).unwrap().unwrap();
    let mut too_long = profile("large");
    *source(&mut too_long) = "é".repeat(MAX_SHADER_SOURCE_BYTES / 2);
    source(&mut too_long).push('x');
    for invalid in [
        profile("invalid\0name"),
        profile(&"x".repeat(MAX_IDENTIFIER_BYTES)),
        too_long,
    ] {
        assert!(matches!(
            save_confirmed(root.path(), Some(&prior), &invalid),
            Err(StoreError::InvalidCandidate(_))
        ));
        assert_eq!(load(root.path()).unwrap().unwrap().profile, old);
    }
}

#[test]
fn error_before_rename_leaves_old_bytes_and_cleans_staging_file() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let path = dir.join(PROFILE_FILENAME);
    save_confirmed(dir, None, &profile("old")).unwrap();
    let prior = load(dir).unwrap().unwrap();
    let old = fs::read(&path).unwrap();
    let err = save_impl(
        dir,
        Some(&prior),
        &profile("next"),
        || Err(io::ErrorKind::Interrupted.into()),
        |_| panic!("not renamed"),
    )
    .unwrap_err();
    assert!(matches!(err, StoreError::Io(e) if e.kind() == io::ErrorKind::Interrupted));
    assert_eq!(fs::read(path).unwrap(), old);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn directory_sync_error_reports_replacement_not_rollback() {
    let root = tempdir().unwrap();
    let dir = root.path();
    save_confirmed(dir, None, &profile("old")).unwrap();
    let prior = load(dir).unwrap().unwrap();
    let err = save_impl(
        dir,
        Some(&prior),
        &profile("new"),
        || Ok(()),
        |_| Err(io::Error::other("injected directory fsync failure")),
    )
    .unwrap_err();
    assert!(matches!(err, StoreError::DurabilityUncertain(_)));
    assert_eq!(
        load(dir).unwrap(),
        Some(SavedProfile::for_save(
            2,
            profile("new").into(),
            Some(&prior)
        ))
    );
    assert!(matches!(
        save_confirmed(dir, Some(&prior), &profile("retry")),
        Err(StoreError::Conflict {
            actual: Some(2),
            ..
        })
    ));
}

// Re-exec one test, not a Cargo build. Only the subprocess receives the fixture directory.
const CHILD_DIR: &str = "PAPERTOY_PROFILE_STORE_TEST_CHILD_DIR";
fn subprocess(test: &str, dir: &Path) -> ExitStatus {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(CHILD_DIR, dir)
        .status()
        .unwrap()
}

#[test]
fn process_death_before_rename_keeps_old_profile_and_releases_lock() {
    if let Some(dir) = std::env::var_os(CHILD_DIR) {
        let dir = Path::new(&dir);
        let prior = load(dir).unwrap().unwrap();
        save_impl(
            dir,
            Some(&prior),
            &profile("uncommitted"),
            || std::process::exit(71),
            |_| unreachable!(),
        )
        .unwrap();
        unreachable!();
    }
    let root = tempdir().unwrap();
    let dir = root.path();
    let path = dir.join(PROFILE_FILENAME);
    save_confirmed(dir, None, &profile("old")).unwrap();
    let prior = load(dir).unwrap().unwrap();
    let old = fs::read(&path).unwrap();
    assert_eq!(
        subprocess(
            "tests::process_death_before_rename_keeps_old_profile_and_releases_lock",
            dir
        )
        .code(),
        Some(71)
    );
    assert_eq!(fs::read(path).unwrap(), old);
    assert_eq!(load(dir).unwrap().unwrap().profile, profile("old"));
    save_confirmed(dir, Some(&prior), &profile("later")).unwrap();
    assert_eq!(load(dir).unwrap().unwrap().profile, profile("later"));
}

#[test]
fn contender_is_busy_in_other_process_until_directory_sync_finishes() {
    if let Some(dir) = std::env::var_os(CHILD_DIR) {
        let dir = Path::new(&dir);
        assert!(matches!(load(dir), Err(StoreError::Busy)));
        assert!(matches!(
            save_confirmed(dir, None, &profile("contender")),
            Err(StoreError::Busy)
        ));
        std::process::exit(72); // also proves --exact matched and executed this case
    }
    let root = tempdir().unwrap();
    let dir = root.path();
    let contend = || {
        assert_eq!(
            subprocess(
                "tests::contender_is_busy_in_other_process_until_directory_sync_finishes",
                dir
            )
            .code(),
            Some(72)
        )
    };
    save_impl(
        dir,
        None,
        &profile("winner"),
        || {
            contend();
            Ok(())
        },
        |directory| {
            contend();
            directory.sync_all()
        },
    )
    .unwrap();
    assert_eq!(load(dir).unwrap().unwrap().profile, profile("winner"));
}

fn pipes(seed: Option<u64>) -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::Pipes {
            theme: PipesTheme::Jade,
            speed: None,
            pipe_count: None,
            camera: Default::default(),
            finish: Default::default(),
            wireframe: false,
            glow: false,
            pulse: Default::default(),
            camera_speed: DropNumber::one(),
            radius: DropNumber::one(),
            audio: Default::default(),
            audio_app: None,
            beat_clock: Default::default(),
            joints: PipesJoints::Mixed,
            seed,
        },
        selected_output: DisplayTarget::All,
        render: RenderPreferences {
            fps_cap: Some(60),
            ..Default::default()
        },
        overrides: Default::default(),
    }
}
fn bundle(origin: &str, snapshot: BundleRef) -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::PaperToy {
            content: PaperToyContent::Bundle {
                origin: origin.into(),
                snapshot,
            },
            brightness: 99,
            audio: Default::default(),
        },
        ..profile("unused")
    }
}
#[test]
fn confirmations_choose_the_lowest_version_and_preserve_cas() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(PROFILE_FILENAME);
    let mut playback = profile("old");
    audio(&mut playback).mode = AudioMode::SystemPlayback;
    let mut mic = playback.clone();
    audio(&mut mic).mode = AudioMode::Microphone;
    audio(&mut mic).recipe = AudioRecipe::SoftGlow;
    let mut both = mic.clone();
    audio(&mut both).mode = AudioMode::SystemAndMicrophone;
    let mut packed = bundle(
        "https://www.shadertoy.com/view/abc123",
        install_bundle(dir, b"bundle").unwrap(),
    );
    packed.overrides.insert(
        "DP-1".into(),
        RenderPreferences {
            fps_cap: Some(20),
            ..Default::default()
        },
    );
    let mut prior = None;
    for (i, (p, version)) in [
        (profile("old"), 1),
        (mic, 2),
        (both, 2),
        (packed, 2),
        (pipes(None), 2),
        (pipes(Some(u64::MAX)), 2),
        (playback, 1),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            save_confirmed(dir, prior.as_ref(), &p).unwrap(),
            i as i64 + 1
        );
        let bytes = fs::read_to_string(&path).unwrap();
        let doc: toml::Value = toml::from_str(&bytes).unwrap();
        assert_eq!(doc["version"].as_integer(), Some(version));
        if version == 1 {
            assert!(doc["last_confirmed"].get("engine").is_none());
        }
        if matches!(p.engine, Engine::Pipes { seed: Some(_), .. }) {
            assert_eq!(
                doc["last_confirmed"]["engine"]["seed"].as_str(),
                Some("18446744073709551615")
            );
        }
        let saved = load(dir).unwrap().unwrap();
        assert_eq!(saved.profile, p);
        assert!(matches!(
            save_confirmed(dir, prior.as_ref(), &p),
            Err(StoreError::Conflict { .. })
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        prior = Some(saved);
    }
}
#[test]
fn pipes_rejects_unsupported_render_settings() {
    let mut p = pipes(None);
    p.selected_output = DisplayTarget::Named("DP-1".into());
    p.validate().unwrap();
    let error = Err("3D Pipes supports display selection and an FPS cap only.");
    p.render.resolution = Some([320, 200]);
    assert_eq!(p.validate(), error);
    p.render.resolution = None;
    p.render.render_scale_percent = Some(100);
    assert_eq!(p.validate(), error);
    p.render.render_scale_percent = None;
    p.overrides.insert("DP-1".into(), p.render);
    assert_eq!(p.validate(), error);
    p.overrides.clear();
    p.render.fps_cap = Some(0);
    assert!(p.validate().is_err());
}
#[test]
fn malformed_v2_preserved_instead_of_falling_back() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(PROFILE_FILENAME);
    save_confirmed(dir, None, &pipes(Some(42))).unwrap();
    let good = fs::read_to_string(&path).unwrap();
    for seed in [
        "42",
        "'-1'",
        "'+2'",
        "'18446744073709551616'",
        "'42'\nbrightness = 99",
        "'42'\nextra = true",
    ] {
        let bad = good.replace("seed = \"42\"", &format!("seed = {seed}"));
        assert_ne!(bad, good);
        fs::write(&path, &bad).unwrap();
        assert!(matches!(load(dir), Err(StoreError::Corrupt(_))));
        assert!(matches!(
            save_confirmed(dir, None, &profile("replacement")),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    }
}
#[test]
fn bundle_reference_and_origin_are_bounded() {
    let r = BundleRef {
        blake3: "a".repeat(64),
        bytes: MAX_BUNDLE_BYTES,
    };
    bundle("/test", r.clone()).validate().unwrap();
    for origin in [
        "relative",
        "/bad\0",
        "https://www.shadertoy.com/view/abc123?bad",
        "https://example.com/view/abc123",
        &"/".repeat(MAX_IDENTIFIER_BYTES + 1),
    ] {
        assert!(bundle(origin, r.clone()).validate().is_err());
    }
    for bytes in [0, MAX_BUNDLE_BYTES + 1] {
        assert!(
            bundle("/test", BundleRef { bytes, ..r.clone() })
                .validate()
                .is_err()
        );
    }
    for blake3 in ["A".repeat(64), "0".repeat(63), "/".repeat(64)] {
        assert!(
            bundle(
                "/test",
                BundleRef {
                    blake3,
                    ..r.clone()
                }
            )
            .validate()
            .is_err()
        );
    }
}
#[test]
fn oversized_install_is_rejected_before_creating_the_store() {
    let root = tempdir().unwrap();
    let oversized = vec![0; MAX_BUNDLE_BYTES as usize + 1];
    assert!(matches!(
        install_bundle(root.path(), &oversized),
        Err(SnapshotError::Invalid(_))
    ));
    assert!(!root.path().join("bundles").exists());
}

#[test]
fn hard_linked_snapshots_fail_until_the_extra_link_is_removed() {
    use std::os::unix::fs::MetadataExt;
    let root = tempdir().unwrap();
    let dir = root.path();
    let data = b"test";
    let r = install_bundle(dir, data).unwrap();
    let path = dir.join("bundles").join(format!("{}.ptbundle", r.blake3));
    let extra = dir.join("extra");
    fs::hard_link(&path, &extra).unwrap();
    assert_eq!(path.metadata().unwrap().nlink(), 2);
    assert!(matches!(
        load_bundle(dir, &r),
        Err(SnapshotError::Invalid(_))
    ));
    assert!(matches!(
        verify_bundle(dir, &r),
        Err(SnapshotError::Invalid(_))
    ));
    assert!(matches!(
        install_bundle(dir, data),
        Err(SnapshotError::Invalid(_))
    ));
    assert_eq!(path.metadata().unwrap().nlink(), 2);
    fs::remove_file(extra).unwrap();
    assert_eq!(install_bundle(dir, data).unwrap(), r);
    assert_eq!(load_bundle(dir, &r).unwrap(), data);
}

#[test]
fn snapshots_are_private_idempotent_and_never_repair_corruption() {
    use std::os::unix::fs::MetadataExt;
    let root = tempdir().unwrap();
    let dir = root.path();
    let data = b"blob";
    assert!(install_bundle(dir, b"").is_err());
    assert!(!dir.join("bundles").exists());
    let r = install_bundle(dir, data).unwrap();
    let parent = dir.join("bundles");
    let path = parent.join(format!("{}.ptbundle", blake3::hash(data)));
    assert_eq!(parent.metadata().unwrap().mode() & 0o7777, 0o700);
    let meta = path.metadata().unwrap();
    assert_eq!(meta.mode() & 0o7777, 0o600);
    assert_eq!(install_bundle(dir, data).unwrap(), r);
    assert_eq!(path.metadata().unwrap().ino(), meta.ino());
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
    assert_eq!(load_bundle(dir, &r).unwrap(), data);
    verify_bundle(dir, &r).unwrap();
    for bad in [b"blub".as_slice(), b"short", b""] {
        fs::write(&path, bad).unwrap();
        assert!(verify_bundle(dir, &r).is_err());
        assert!(install_bundle(dir, data).is_err());
        assert_eq!(fs::read(&path).unwrap(), bad);
    }
    fs::remove_file(&path).unwrap();
    assert!(load_bundle(dir, &r).is_err());
    assert_eq!(install_bundle(dir, data).unwrap(), r);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(verify_bundle(dir, &r).is_err());
}
#[test]
fn snapshot_links_and_public_directories_are_rejected() {
    let root = tempdir().unwrap();
    let dir = root.path();
    let data = b"test";
    let r = install_bundle(dir, data).unwrap();
    let parent = dir.join("bundles");
    let name = format!("{}.ptbundle", r.blake3);
    let path = parent.join(&name);
    let real = dir.join("real");
    fs::rename(&path, &real).unwrap();
    symlink(&real, &path).unwrap();
    assert!(load_bundle(dir, &r).is_err());
    assert!(install_bundle(dir, data).is_err());
    assert!(path.is_symlink());
    fs::remove_file(&path).unwrap();
    fs::rename(&real, &path).unwrap();
    fs::rename(&parent, &real).unwrap();
    symlink(&real, &parent).unwrap();
    assert!(verify_bundle(dir, &r).is_err());
    assert!(install_bundle(dir, data).is_err());
    fs::remove_file(&parent).unwrap();
    fs::rename(&real, &parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(load_bundle(dir, &r).is_err());
    assert!(install_bundle(dir, data).is_err());
}

#[test]
fn drop_profile_round_trips_without_resolving_preset_paths_or_rewriting() {
    let dir = tempfile::tempdir().unwrap();
    let settings = DropSettings {
        preset: DropPreset::Directory {
            path: "/media/missing milk presets".into(),
        },
        deck_b: Some("/media/missing deck.MILK".into()),
        deck_b_bundled: None,
        blend_mode: DropBlend::LumaKey,
        blend_weight: 0.15.try_into().unwrap(),
        kaleidoscope: 6,
        hue_shift: 360.0.try_into().unwrap(),
        saturation: 2.0.try_into().unwrap(),
        brightness: 0.0.try_into().unwrap(),
        preset_duration: 0.001.try_into().unwrap(),
        cycle: DropCycle::Legacy,
        beat_sensitivity: (f32::MAX as f64).try_into().unwrap(),
        audio: AudioMode::Microphone,
        audio_app: None,
        hardcut: DropHardcut::Off,
        speed: 1.0,
        bloom: 0.0.try_into().unwrap(),
        mirror: DropMirror::Off,
        vignette: 0.0.try_into().unwrap(),
        chromatic: 0.0.try_into().unwrap(),
        beat_clock: Default::default(),
    };
    let profile = ConfirmedProfile {
        engine: Engine::Drop { settings },
        selected_output: DisplayTarget::All,
        render: RenderPreferences {
            fps_cap: Some(240),
            ..Default::default()
        },
        overrides: Default::default(),
    };
    let dir = dir.path().join("profiles");
    std::fs::create_dir(&dir).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let revision = save_confirmed(&dir, None, &profile).unwrap();
    let path = dir.join(PROFILE_FILENAME);
    let raw = std::fs::read(&path).unwrap();
    assert!(std::str::from_utf8(&raw).unwrap().contains("version = 2"));
    assert_eq!(
        load(&dir).unwrap(),
        Some(SavedProfile::for_save(revision, profile.into(), None))
    );
    assert_eq!(std::fs::read(&path).unwrap(), raw);
}

#[test]
fn drop_profile_rejects_invalid_intent_and_defaults_to_silent_bundled() {
    let defaults = DropSettings::default();
    assert_eq!(defaults.audio, AudioMode::Off);
    assert_eq!(defaults.preset, DropPreset::Bundled {});
    assert!(DropNumber::try_from(f64::NAN).is_err());
    assert!(DropNumber::try_from(f64::INFINITY).is_err());
    for field in [
        "blend_weight = 1.001",
        "hue_shift = -1.0",
        "hue_shift = 360.001",
        "saturation = 2.01",
        "brightness = -0.01",
        "preset_duration = 0.0",
        "preset_duration = 1000000001.0",
        "beat_sensitivity = -0.01",
        "beat_sensitivity = 4e38",
        "kaleidoscope = 3",
        "audio = 'system-and-microphone'",
        "deck_b = '/etc/passwd'",
        "deck_b = '--not-a-flag.milk'",
        "preset = { kind = 'file', path = 'relative.milk' }",
        "preset = { kind = 'directory', path = 'relative' }",
        "preset = { kind = 'directory', path = \"/bad\\tpath\" }",
    ] {
        let parsed = toml::from_str::<DropSettings>(field).unwrap();
        assert!(parsed.validate().is_err(), "accepted {field}");
    }
    for field in [
        "beat_sensitivity = nan",
        "blend_mode = 'unknown'",
        "unexpected = 1",
    ] {
        assert!(
            toml::from_str::<DropSettings>(field).is_err(),
            "accepted {field}"
        );
    }
}

#[test]
fn bundled_drop_preset_rejects_every_extra_field() {
    let old = "preset = { kind = 'bundled' }";
    let settings = toml::from_str::<DropSettings>(old).unwrap();
    assert_eq!(settings.preset, DropPreset::Bundled {});
    assert_eq!(
        toml::from_str::<DropSettings>(&toml::to_string(&settings).unwrap()).unwrap(),
        settings
    );
    for (key, value) in [("path", "'/unexpected.milk'"), ("anything_else", "17")] {
        let input = format!("preset = {{ kind = 'bundled', {key} = {value} }}");
        let error = toml::from_str::<DropSettings>(&input)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("unknown field") && error.contains(key),
            "{error}"
        );
    }
}

#[test]
fn drop_starters_and_mashups_round_trip_in_v2_and_v3() {
    for preset in [
        DropPreset::BundledPreset {
            name: "10-aurora-warp.milk".into(),
        },
        DropPreset::Mashup {
            seed: u64::MAX,
            dir: None,
        },
        DropPreset::Mashup {
            seed: 0,
            dir: Some("/missing custom presets".into()),
        },
        DropPreset::MashupSlots {
            motion: "01-motion.milk".into(),
            overlays: "02-overlays.milk".into(),
            warp: "03-warp.milk".into(),
            comp: "04-comp.milk".into(),
        },
    ] {
        let root = tempfile::tempdir().unwrap();
        let profile = ConfirmedProfile {
            engine: Engine::Drop {
                settings: DropSettings {
                    preset: preset.clone(),
                    deck_b_bundled: Some("07-kaleido-lotus.milk".into()),
                    ..Default::default()
                },
            },
            selected_output: DisplayTarget::All,
            render: Default::default(),
            overrides: Default::default(),
        };
        save_confirmed(root.path(), None, &profile).unwrap();
        let path = root.path().join(PROFILE_FILENAME);
        let v2 = load(root.path()).unwrap().unwrap();
        assert!(!v2.is_v3());
        assert_eq!(v2.profile.single(), Some(&profile));
        let doc = fs::read_to_string(path).unwrap();
        assert!(!doc.contains("deck_b ="));
        if let DropPreset::Mashup { dir: None, .. } = preset {
            assert!(!doc.contains("dir ="));
            assert!(doc.contains("seed = \"18446744073709551615\""));
        }
        let independent = WallpaperProfile::Independent {
            assignments: [(
                "DP-1".into(),
                Assignment {
                    engine: profile.engine,
                    render: profile.render,
                },
            )]
            .into(),
            overrides: Default::default(),
        };
        save_wallpaper(root.path(), Some(&v2), &independent).unwrap();
        let v3 = load(root.path()).unwrap().unwrap();
        assert!(v3.is_v3());
        assert_eq!(v3.profile, independent);
    }
}

#[test]
fn explicit_mashup_requires_four_literal_comma_free_basenames() {
    let fields = ["motion", "overlays", "warp", "comp"];
    for slot in fields {
        for bad in [
            "parent/a.milk",
            "../a.milk",
            "a,b.milk",
            "absolute.MILK",
            "a\\b.milk",
            "",
        ] {
            let values = fields.map(|field| {
                format!(
                    "{field} = '{}'",
                    if field == slot { bad } else { "valid.milk" }
                )
            });
            let doc = format!(
                "preset = {{ kind = 'mashup-slots', {} }}",
                values.join(", ")
            );
            assert!(
                toml::from_str::<DropSettings>(&doc)
                    .unwrap()
                    .validate()
                    .is_err(),
                "{doc}"
            );
        }
    }
    assert!(toml::from_str::<DropSettings>("preset = { kind = 'mashup-slots', motion = 'm.milk', overlays = 'o.milk', warp = 'w.milk' }").is_err());
}

#[test]
fn drop_starter_basename_and_deck_b_exclusion() {
    let oversized = format!("{}.milk", "x".repeat(MAX_IDENTIFIER_BYTES - 4));
    for invalid in [
        "",
        "foo.MILK",
        "../foo.milk",
        "foo/other.milk",
        "a\\b.milk",
        "a..b.milk",
        "tab\there.milk",
        "del\u{007f}.milk",
        "nel\u{0085}.milk",
        &oversized,
    ] {
        assert!(validate_bundled_preset(invalid).is_err(), "{invalid:?}");
        let a = DropSettings {
            preset: DropPreset::BundledPreset {
                name: invalid.into(),
            },
            ..Default::default()
        };
        let b = DropSettings {
            deck_b_bundled: Some(invalid.into()),
            ..Default::default()
        };
        assert!(a.validate().is_err());
        assert!(b.validate().is_err());
    }
    assert!(
        validate_bundled_preset(&format!("{}.milk", "x".repeat(MAX_IDENTIFIER_BYTES - 5))).is_ok()
    );
    let both: DropSettings =
        toml::from_str("deck_b = '/local.milk'\ndeck_b_bundled = 'starter.milk'").unwrap();
    assert!(both.validate().is_err());
    for invalid in ["", "relative/presets", "/bad\npath"] {
        assert!(
            DropSettings {
                preset: DropPreset::Mashup {
                    seed: 1,
                    dir: Some(invalid.into())
                },
                ..Default::default()
            }
            .validate()
            .is_err(),
            "{invalid:?}"
        );
    }
}

#[test]
fn native_expansions_validate_and_keep_legacy_defaults_absent() {
    let legacy: DropSettings = toml::from_str("preset = { kind = 'bundled' }").unwrap();
    assert_eq!(f64::from(legacy.bloom), 0.0);
    assert!(legacy.mirror.is_off());
    let encoded = toml::to_string(&legacy).unwrap();
    assert!(!encoded.contains("bloom") && !encoded.contains("mirror"));
    for (blend, mode) in [
        (DropBlend::Mix, "mix"),
        (DropBlend::Add, "add"),
        (DropBlend::Screen, "screen"),
        (DropBlend::Multiply, "multiply"),
        (DropBlend::Difference, "difference"),
        (DropBlend::LumaKey, "luma-key"),
        (DropBlend::Wipe, "wipe"),
        (DropBlend::RadialSplit, "radial-split"),
        (DropBlend::BeatCrossfade, "beat-crossfade"),
        (DropBlend::SpiralWipe, "spiral-wipe"),
    ] {
        for mirror in [
            DropMirror::Off,
            DropMirror::Horizontal,
            DropMirror::Vertical,
            DropMirror::Quad,
        ] {
            let original = DropSettings {
                blend_mode: blend,
                mirror,
                bloom: 0.8.try_into().unwrap(),
                ..legacy.clone()
            };
            let text = toml::to_string(&original).unwrap();
            assert!(text.contains(&format!("blend_mode = \"{mode}\"")));
            assert_eq!(toml::from_str::<DropSettings>(&text).unwrap(), original);
            original.validate().unwrap();
        }
    }
    for invalid in [-0.01, 1.01] {
        assert!(
            DropSettings {
                bloom: invalid.try_into().unwrap(),
                ..legacy.clone()
            }
            .validate()
            .is_err()
        );
    }
    let old: Engine = toml::from_str("kind = 'pipes'\ntheme = 'jade'\njoints = 'mixed'").unwrap();
    let old_text = toml::to_string(&old).unwrap();
    assert!(!old_text.contains("speed") && !old_text.contains("pipe_count"));
    for theme in [
        PipesTheme::Classic,
        PipesTheme::Jade,
        PipesTheme::Everforest,
        PipesTheme::Cyber,
        PipesTheme::Copper,
        PipesTheme::Mono,
        PipesTheme::Nord,
        PipesTheme::Sunset,
    ] {
        for (speed, pipe_count, valid) in [
            (0.25, 1, true),
            (4.0, 8, true),
            (0.24, 1, false),
            (4.01, 1, false),
            (1.0, 0, false),
            (1.0, 9, false),
        ] {
            let engine = Engine::Pipes {
                theme,
                joints: PipesJoints::Mixed,
                seed: Some(7),
                speed: Some(speed.try_into().unwrap()),
                pipe_count: Some(pipe_count),
                camera: Default::default(),
                finish: Default::default(),
                wireframe: false,
                glow: false,
                pulse: Default::default(),
                camera_speed: DropNumber::one(),
                radius: DropNumber::one(),
                audio: Default::default(),
                audio_app: None,
                beat_clock: Default::default(),
            };
            let text = toml::to_string(&engine).unwrap();
            assert_eq!(toml::from_str::<Engine>(&text).unwrap(), engine);
            let profile = ConfirmedProfile {
                engine,
                selected_output: DisplayTarget::All,
                render: Default::default(),
                overrides: Default::default(),
            };
            assert_eq!(profile.validate().is_ok(), valid);
        }
    }
}

#[test]
fn round_two_drop_fx_default_omission_validation_and_round_trip() {
    let legacy = toml::to_string(&DropSettings::default()).unwrap();
    assert!(!legacy.contains("vignette") && !legacy.contains("chromatic"));
    for field in ["vignette", "chromatic"] {
        for (value, valid) in [
            (0.0, true),
            (0.52, true),
            (1.0, true),
            (-0.1, false),
            (1.1, false),
        ] {
            let settings: DropSettings = toml::from_str(&format!("{field} = {value:.2}")).unwrap();
            assert_eq!(settings.validate().is_ok(), valid);
            let text = toml::to_string(&settings).unwrap();
            assert_eq!(text.contains(field), value != 0.0);
            assert_eq!(toml::from_str::<DropSettings>(&text).unwrap(), settings);
        }
    }
}

#[test]
fn pipes_style_audio_defaults_round_trip_and_count_as_an_audio_owner() {
    let legacy = "kind = 'pipes'\ntheme = 'jade'\njoints = 'mixed'\n";
    let old: Engine = toml::from_str(legacy).unwrap();
    let text = toml::to_string(&old).unwrap();
    assert!(
        ["camera", "finish", "audio"]
            .iter()
            .all(|key| !text.contains(key))
    );
    for camera in ["static", "orbit", "drift"] {
        for finish in ["glossy", "matte", "metallic"] {
            for audio in [
                "off",
                "system-playback",
                "microphone",
                "system-and-microphone",
            ] {
                let engine: Engine = toml::from_str(&format!(
                    "{legacy}camera = '{camera}'\nfinish = '{finish}'\naudio = '{audio}'"
                ))
                .unwrap();
                assert_eq!(
                    toml::from_str::<Engine>(&toml::to_string(&engine).unwrap()).unwrap(),
                    engine
                );
                let assignment = Assignment {
                    render: Default::default(),
                    engine,
                };
                assert_eq!(
                    assignment.launch("DP-1").validate().is_ok(),
                    audio != "system-and-microphone"
                );
                let mut shared = WallpaperProfile::Independent {
                    assignments: BTreeMap::from([
                        ("DP-1".into(), assignment.clone()),
                        ("DP-2".into(), assignment),
                    ]),
                    overrides: Default::default(),
                };
                assert_eq!(shared.validate().is_ok(), audio == "off");
                if let WallpaperProfile::Independent { assignments, .. } = &mut shared {
                    for a in assignments.values_mut() {
                        a.engine.disable_audio();
                    }
                }
                assert!(shared.validate().is_ok());
            }
        }
    }
}

#[test]
fn round_two_beat_recipe_ids_and_default_strengths() {
    assert_eq!(
        (
            AudioRecipe::FilmGrain.wire_id(),
            AudioRecipe::FilmGrain.new_recipe_strength()
        ),
        (9, Some(55))
    );
    assert_eq!(
        (
            AudioRecipe::RadialBlur.wire_id(),
            AudioRecipe::RadialBlur.new_recipe_strength()
        ),
        (10, Some(60))
    );
}

#[test]
fn drop_new_preset_kinds_reject_unknown_fields_and_invalid_seeds() {
    for preset in [
        "kind = 'bundled-preset', name = 'ok.milk', path = '/extra'",
        "kind = 'bundled-preset'",
        "kind = 'mashup', seed = '0', name = 'extra.milk'",
        "kind = 'mashup'",
        "kind = 'mashup', seed = '-1'",
        "kind = 'mashup', seed = '+1'",
        "kind = 'mashup', seed = '18446744073709551616'",
    ] {
        assert!(
            toml::from_str::<DropSettings>(&format!("preset = {{ {preset} }}")).is_err(),
            "{preset}"
        );
    }
}

#[test]
fn round_six_beat_recipes_preserve_wire_ids_and_round_trip() {
    let all = [
        (AudioRecipe::ShaderOnly, 0, "shader-only", None),
        (AudioRecipe::SoftGlow, 1, "soft-glow", None),
        (AudioRecipe::PulseZoom, 2, "pulse-zoom", None),
        (AudioRecipe::HeatShift, 3, "heat-shift", None),
        (AudioRecipe::ImpactFlash, 4, "impact-flash", None),
        (AudioRecipe::ShockRing, 5, "shock-ring", None),
        (AudioRecipe::PrismBloom, 6, "prism-bloom", Some(65)),
        (AudioRecipe::BassRipple, 7, "bass-ripple", Some(65)),
        (AudioRecipe::KaleidoPulse, 8, "kaleido-pulse", Some(60)),
        (AudioRecipe::FilmGrain, 9, "film-grain", Some(55)),
        (AudioRecipe::RadialBlur, 10, "radial-blur", Some(60)),
        (AudioRecipe::VignettePulse, 11, "vignette-pulse", Some(70)),
        (AudioRecipe::ScanlineSync, 12, "scanline-sync", Some(65)),
        (AudioRecipe::ChromaSplit, 13, "chroma-split", Some(70)),
        (AudioRecipe::ZoomTwist, 14, "zoom-twist", Some(70)),
        (AudioRecipe::VelvetPulse, 15, "velvet-pulse", Some(70)),
        (AudioRecipe::HorizonSway, 16, "horizon-sway", Some(70)),
    ];
    let tmp = tempdir().unwrap();
    let mut prior = None;
    for (recipe, id, kebab, strength) in all {
        assert_eq!(recipe.wire_id(), id);
        assert_eq!(recipe.new_recipe_strength(), strength);
        if id >= 11 {
            let mut p = profile("round6");
            let a = audio(&mut p);
            a.mode = AudioMode::SystemPlayback;
            a.recipe = recipe;
            assert!(p.legacy_glsl().is_none());
            save_confirmed(tmp.path(), prior.as_ref(), &p).unwrap();
            let text = fs::read_to_string(tmp.path().join(PROFILE_FILENAME)).unwrap();
            assert!(text.starts_with("version = 2\n"));
            assert!(text.contains(&format!("recipe = \"{kebab}\"")));
            prior = load(tmp.path()).unwrap();
            assert_eq!(prior.as_ref().unwrap().profile, p);
        }
    }
}

#[test]
fn round_six_beat_clock_defaults_validation_and_standalone_hybrid() {
    assert_eq!(
        BeatClockSettings::default(),
        BeatClockSettings {
            enabled: false,
            port: 41920,
        }
    );
    assert!(BeatClockSettings::default().active_port().is_none());
    for (port, valid) in [
        (0, false),
        (1023, false),
        (1024, true),
        (41920, true),
        (65535, true),
    ] {
        let clock = BeatClockSettings {
            enabled: true,
            port,
        };
        assert_eq!(clock.validate().is_ok(), valid);
        assert_eq!(clock.active_port(), Some(port));
    }

    // Backward-compatible omission when default; v2 round-trip when enabled.
    let tmp = tempdir().unwrap();
    let mut p = profile("clock");
    save_confirmed(tmp.path(), None, &p).unwrap();
    let raw_default = fs::read_to_string(tmp.path().join(PROFILE_FILENAME)).unwrap();
    assert!(!raw_default.contains("beat_clock"));

    // Standalone beat clock works with AudioMode::Off + recipe + modulation,
    // does not count as PipeWire audio capture, and still blocks channel0.
    let mut prior = load(tmp.path()).unwrap();
    let a = audio(&mut p);
    a.mode = AudioMode::Off;
    a.beat_clock = BeatClockSettings {
        enabled: true,
        port: 41920,
    };
    a.recipe = AudioRecipe::ChromaSplit;
    a.controls.time_reactive = true;
    a.controls.visual_reactive = true;
    a.controls.visual_style = AudioVisualStyle::Vortex;
    assert!(!p.engine.uses_audio());
    assert!(p.legacy_glsl().is_none());
    save_confirmed(tmp.path(), prior.as_ref(), &p).unwrap();
    let text = fs::read_to_string(tmp.path().join(PROFILE_FILENAME)).unwrap();
    assert!(text.starts_with("version = 2\n") && text.contains("beat_clock"));
    prior = load(tmp.path()).unwrap();
    assert_eq!(prior.as_ref().unwrap().profile, p);

    audio(&mut p).controls.bind_audio_channel0 = true;
    assert!(p.validate().is_err());

    // Hybrid mode (SystemPlayback + BeatClock + channel0) validates and round-trips.
    audio(&mut p).mode = AudioMode::SystemPlayback;
    audio(&mut p).beat_clock.port = 50000;
    assert!(p.engine.uses_audio());
    save_confirmed(tmp.path(), prior.as_ref(), &p).unwrap();
    assert_eq!(load(tmp.path()).unwrap().unwrap().profile, p);

    // Invalid port rejected on PaperToy, Pipes, and Drop.
    audio(&mut p).beat_clock.port = 1023;
    assert!(p.validate().is_err());
    let bad_drop = DropSettings {
        beat_clock: BeatClockSettings {
            enabled: true,
            port: 80,
        },
        ..Default::default()
    };
    assert!(bad_drop.validate().is_err());
    let ok_drop = DropSettings {
        beat_clock: BeatClockSettings {
            enabled: true,
            port: 41920,
        },
        ..Default::default()
    };
    ok_drop.validate().unwrap();
    let drop_toml = toml::to_string(&ok_drop).unwrap();
    assert!(drop_toml.contains("beat_clock"));
    assert_eq!(toml::from_str::<DropSettings>(&drop_toml).unwrap(), ok_drop);
    assert!(
        !toml::to_string(&DropSettings::default())
            .unwrap()
            .contains("beat_clock")
    );

    // Separate ports can coexist without sharing a socket or capture stream.
    let mut multi = WallpaperProfile::Independent {
        assignments: BTreeMap::from([
            (
                "DP-1".into(),
                Assignment {
                    render: Default::default(),
                    engine: Engine::Pipes {
                        theme: PipesTheme::Tokyo,
                        joints: PipesJoints::Classic,
                        seed: None,
                        speed: None,
                        pipe_count: None,
                        camera: Default::default(),
                        finish: Default::default(),
                        wireframe: true,
                        glow: false,
                        pulse: Default::default(),
                        camera_speed: DropNumber::one(),
                        radius: DropNumber::one(),
                        audio: AudioMode::Off,
                        audio_app: None,
                        beat_clock: BeatClockSettings {
                            enabled: true,
                            port: 41920,
                        },
                    },
                },
            ),
            (
                "DP-2".into(),
                Assignment {
                    render: Default::default(),
                    engine: Engine::Drop { settings: ok_drop },
                },
            ),
        ]),
        overrides: Default::default(),
    };
    assert!(
        multi
            .validate()
            .unwrap_err()
            .contains("unique across monitors")
    );
    let WallpaperProfile::Independent { assignments, .. } = &mut multi else {
        unreachable!();
    };
    let Engine::Drop { settings } = &mut assignments.get_mut("DP-2").unwrap().engine else {
        unreachable!();
    };
    settings.beat_clock.port += 1;
    multi.validate().unwrap();
}

#[test]
fn round_six_drop_blends_round_trip() {
    for (blend_mode, name) in [
        (DropBlend::LumaMask, "luma-mask"),
        (DropBlend::KaleidoMerge, "kaleido-merge"),
        (DropBlend::WaveWipe, "wave-wipe"),
        (DropBlend::RingBurst, "ring-burst"),
    ] {
        let settings = DropSettings {
            blend_mode,
            ..Default::default()
        };
        let text = toml::to_string(&settings).unwrap();
        assert!(text.contains(&format!("blend_mode = \"{name}\"")));
        assert_eq!(toml::from_str::<DropSettings>(&text).unwrap(), settings);
    }
}

#[test]
fn round_six_pipes_twelve_themes_and_wireframe_round_trip() {
    let legacy = "kind = 'pipes'\ntheme = 'jade'\njoints = 'mixed'\n";
    let old: Engine = toml::from_str(legacy).unwrap();
    let encoded = toml::to_string(&old).unwrap();
    assert!(!encoded.contains("wireframe") && !encoded.contains("beat_clock"));
    for (theme, name) in [
        (PipesTheme::Classic, "classic"),
        (PipesTheme::Jade, "jade"),
        (PipesTheme::Everforest, "everforest"),
        (PipesTheme::Cyber, "cyber"),
        (PipesTheme::Copper, "copper"),
        (PipesTheme::Mono, "mono"),
        (PipesTheme::Nord, "nord"),
        (PipesTheme::Sunset, "sunset"),
        (PipesTheme::Tokyo, "tokyo"),
        (PipesTheme::Amber, "amber"),
        (PipesTheme::Vapor, "vapor"),
        (PipesTheme::Aurora, "aurora"),
        (PipesTheme::Catppuccin, "catppuccin"),
        (PipesTheme::Gruvbox, "gruvbox"),
        (PipesTheme::Dracula, "dracula"),
        (PipesTheme::Rosepine, "rosepine"),
    ] {
        for wireframe in [false, true] {
            let engine = Engine::Pipes {
                theme,
                joints: PipesJoints::Teapot,
                seed: Some(7),
                speed: None,
                pipe_count: None,
                camera: Default::default(),
                finish: Default::default(),
                wireframe,
                glow: false,
                pulse: Default::default(),
                camera_speed: DropNumber::one(),
                radius: DropNumber::one(),
                audio: AudioMode::Off,
                audio_app: None,
                beat_clock: Default::default(),
            };
            let text = toml::to_string(&engine).unwrap();
            assert!(text.contains(&format!("theme = \"{name}\"")));
            assert_eq!(text.contains("wireframe = true"), wireframe);
            assert_eq!(toml::from_str::<Engine>(&text).unwrap(), engine);
        }
    }
}

#[test]
fn pipes_published_geometry_round_trips_validates_and_omits_defaults() {
    let mut profile = pipes(None);
    let old = "kind = 'pipes'\ntheme = 'jade'\njoints = 'mixed'\n";
    let legacy: Engine = toml::from_str(old).unwrap();
    let explicit: Engine = toml::from_str(&format!(
        "{old}camera_speed = 1.0\nradius = 1.0\nglow = false\npulse = 0.0\n"
    ))
    .unwrap();
    assert_eq!(legacy, explicit);
    let text = toml::to_string(&explicit).unwrap();
    assert!(
        ["camera_speed", "radius", "glow", "pulse"]
            .into_iter()
            .all(|key| !text.contains(key))
    );
    for (cam, rad, valid) in [
        (0.25, 0.5, true),
        (4., 2., true),
        (0.249, 1., false),
        (4.001, 1., false),
        (1., 0.499, false),
        (1., 2.001, false),
    ] {
        let Engine::Pipes {
            joints,
            camera_speed,
            radius,
            glow,
            ..
        } = &mut profile.engine
        else {
            unreachable!()
        };
        *joints = PipesJoints::Crystal;
        *camera_speed = cam.try_into().unwrap();
        *radius = rad.try_into().unwrap();
        *glow = true;
        assert_eq!(profile.validate().is_ok(), valid);
        let text = toml::to_string(&profile).unwrap();
        assert_eq!(toml::from_str::<ConfirmedProfile>(&text).unwrap(), profile);
    }
}

#[test]
fn drop_cycle_round_trips_and_releases_clock_on_copy() {
    let legacy = DropSettings::default();
    assert!(!toml::to_string(&legacy).unwrap().contains("cycle"));
    for (cycle, valid) in [
        (DropCycle::Seconds(4), false),
        (DropCycle::Seconds(5), true),
        (DropCycle::Seconds(86401), false),
        (DropCycle::Bars(0), false),
        (DropCycle::Bars(1), true),
        (DropCycle::Bars(65), false),
    ] {
        let mut settings = DropSettings {
            cycle,
            beat_clock: BeatClockSettings {
                enabled: true,
                port: 41920,
            },
            ..legacy.clone()
        };
        assert_eq!(settings.validate().is_ok(), valid);
        assert_eq!(
            toml::from_str::<DropSettings>(&toml::to_string(&settings).unwrap()).unwrap(),
            settings
        );
        settings.beat_clock.enabled = false;
        if matches!(cycle, DropCycle::Bars(_)) {
            assert!(settings.validate().is_err());
        }
        settings.preset = DropPreset::BundledPreset {
            name: "valid.milk".into(),
        };
        assert!(settings.validate().is_err());
    }
    let mut engine = Engine::Drop {
        settings: DropSettings {
            cycle: DropCycle::Bars(4),
            beat_clock: BeatClockSettings {
                enabled: true,
                port: 41920,
            },
            ..legacy.clone()
        },
    };
    assert_eq!(engine.beat_clock_port(), Some(41920));
    engine.disable_beat_clock();
    assert_eq!(engine.beat_clock_port(), None);
    assert_eq!(engine, Engine::Drop { settings: legacy });
}

#[test]
fn paperx_transition_duration_round_trips_and_omits_zero() {
    for (transition_ms, valid) in [(0, true), (1, true), (2000, true), (2001, false)] {
        let settings = PaperXSettings {
            transition_ms,
            ..Default::default()
        };
        let text = toml::to_string(&settings).unwrap();
        assert_eq!(text.contains("transition_ms"), transition_ms != 0);
        assert_eq!(toml::from_str::<PaperXSettings>(&text).unwrap(), settings);
        assert_eq!(settings.validate().is_ok(), valid);
    }
}
