use super::*;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::sync::mpsc;
use std::time::Instant;

fn paper(c: &Controller) -> &Renderer {
    c.active.shared().and_then(OwnedRenderer::papertoy).unwrap()
}

fn with_source(profile: &ConfirmedProfile, source: &str) -> ConfirmedProfile {
    let mut p = profile.clone();
    let store::Engine::PaperToy {
        content: store::PaperToyContent::Glsl { shader_source, .. },
        ..
    } = &mut p.engine
    else {
        panic!()
    };
    *shader_source = source.into();
    p
}

fn seed(target: &str) -> String {
    format!(
        "# do not rewrite on restore\nversion = 1\nrevision = 7\n[last_confirmed]\nshader_path = '/missing/seed.glsl'\nshader_source = 'seed'\nselected_output = {target}\n"
    )
}

fn quiet_fixture(root: &Path) -> Controller {
    let bin = root.join("renderer");
    fs::write(&bin, include_str!("mock_renderer.py")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    Controller::new(bin, root.into(), root.join("config"), Default::default())
}

fn audio_apply(root: &Path, mode: AudioMode, brightness: u8) -> Action {
    let path = root.join("music.glsl");
    fs::write(&path, "music").unwrap();
    Action::Apply(
        ShaderSource::Library(path),
        DisplayTarget::All,
        Default::default(),
        mode,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        brightness,
    )
}

#[test]
fn playlist_worker_rechecks_quiet_pause_and_microphone_consent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = quiet_fixture(root);
    let run = |id, c: &mut Controller, audio, automatic| {
        let action = audio_apply(root, audio, 100);
        c.work(Job(
            id,
            Action::PlaylistNext(Box::new(action), automatic),
            c.quiet.epoch,
        ))
    };
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    let original = c.saved.clone();
    for audio in [AudioMode::Microphone, AudioMode::SystemAndMicrophone] {
        assert!(run(2, &mut c, audio, true).unwrap_err().contains("skipped"));
        assert!(c.microphone_prompt.is_none());
        assert_eq!(c.saved, original);
        assert!(
            run(3, &mut c, audio, false)
                .unwrap_err()
                .contains("confirm microphone")
        );
        assert!(c.microphone_prompt.is_some());
        assert_eq!(c.saved, original);
        c.work(Job(4, Action::CancelMicrophone, c.quiet.epoch))
            .unwrap();
    }
    c.work(Job(5, Action::Pause, c.quiet.epoch)).unwrap();
    assert!(
        run(6, &mut c, AudioMode::Off, true)
            .unwrap_err()
            .contains("active wallpaper")
    );
    assert!(!c.active.is_running());
    c.work(Job(7, Action::SetQuiet(true), c.quiet.epoch))
        .unwrap();
    assert!(
        run(8, &mut c, AudioMode::Off, false)
            .unwrap_err()
            .contains("Quiet")
    );
    assert_eq!(c.saved, original);
    assert!(!c.active.is_running());
}

#[test]
fn paperx_microphone_requires_explicit_consent_for_each_new_stream() {
    for independent in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut c = multi_fixture(root.path());
        c.paperx_renderer = Some(crate::paperx::mock_binary(root.path()));
        fs::write(root.path().join("allow-audio"), "").unwrap();
        let mut p = crate::paperx::fixture("glmatrix");
        if independent {
            p.selected_output = DisplayTarget::Named("DP-1".into());
        }
        let store::Engine::PaperX { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.audio_mode = AudioMode::Microphone;
        let mut reply = None;
        let (tx, rx) = mpsc::sync_channel(1);
        let scene = Action::ApplyScene(p.clone().into());
        let _ = c.work_reporting(
            Job(1, Action::Control(Box::new(scene), None, tx), 0),
            &mut |r| {
                if let Some((tx, v)) = r.control_completion {
                    tx.send(v).unwrap();
                    reply = Some(());
                }
            },
        );
        assert_eq!(reply, Some(()));
        assert_eq!(rx.recv().unwrap()["error"]["code"], crate::control::MIC);
        assert!(!c.active.is_running() && c.microphone_prompt.is_none());
        let apply = |p| {
            if independent {
                Action::PerMonitor(Box::new(Action::ApplyPaperX(p)))
            } else {
                Action::ApplyPaperX(p)
            }
        };
        assert!(
            c.work(Job(2, apply(p.clone()), 0))
                .unwrap_err()
                .contains("microphone")
        );
        assert!(!root.path().join("paperx-pid").exists());
        c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
        assert_eq!(
            c.current_audio_owner().unwrap().audio(),
            Some(AudioMode::Microphone)
        );
        assert!(
            fs::read_to_string(root.path().join("paperx-args"))
                .unwrap()
                .contains("--audio-source\nmic")
        );
        c.work(Job(4, Action::Pause, 0)).unwrap();
        assert!(!c.active.is_running());
        assert!(
            c.work(Job(5, apply(p), 0))
                .unwrap_err()
                .contains("microphone")
        );
        assert!(c.microphone_prompt.is_some());
    }
}

#[test]
fn paperx_fx_timeout_requires_fresh_microphone_consent_before_replacement() {
    for independent in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut c = multi_fixture(root.path());
        c.paperx_renderer = Some(crate::paperx::mock_binary(root.path()));
        fs::write(root.path().join("allow-audio"), "").unwrap();
        let mut p = crate::paperx::fixture("glmatrix");
        if independent {
            p.selected_output = DisplayTarget::Named("DP-1".into());
            c.work(Job(
                1,
                monitor_apply(root.path(), "DP-2", "peer", AudioMode::Off, 100, None),
                0,
            ))
            .unwrap();
        }
        let peer = independent.then(|| monitor_pid(root.path(), "DP-2"));
        let with_pulse = |mut p: ConfirmedProfile, pulse| {
            let store::Engine::PaperX { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.audio_mode = AudioMode::Microphone;
            settings.beat_pulse = pulse;
            let action = Action::ApplyPaperX(p);
            if independent {
                Action::PerMonitor(Box::new(action))
            } else {
                action
            }
        };
        assert!(
            c.work(Job(2, with_pulse(p.clone(), 0.), 0))
                .unwrap_err()
                .contains("microphone")
        );
        let prompt = |c: &mut Controller, id| {
            let report = c.status_report(id, String::new(), false);
            let (token, mode, label) = report.microphone_prompt.expect("visible PaperX consent");
            assert_eq!((token, mode), (id, AudioMode::Microphone));
            assert!(label.starts_with(crate::paperx::TITLE), "{label}");
        };
        prompt(&mut c, 2);
        c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
        let starts = || fs::read_to_string(root.path().join("paperx-mic-starts")).unwrap();
        let first = starts();
        let old = Path::new("/proc").join(first.trim());
        c.work(Job(4, with_pulse(p.clone(), 0.25), 0)).unwrap();
        assert!(old.exists());
        assert_eq!(starts(), first);
        let saved = c.dir.join(store::PROFILE_FILENAME);
        let before = fs::read(&saved).unwrap();
        fs::write(root.path().join("stall-fx"), "").unwrap();
        assert!(
            c.work(Job(5, with_pulse(p, 0.5), 0))
                .unwrap_err()
                .contains("Confirm microphone capture to restart")
        );
        assert_eq!(
            fs::read_to_string(root.path().join("paperx-control")).unwrap(),
            "FX 1 pulse=0.25 glow=0 vignette=0\nFX 2 pulse=0.5 glow=0 vignette=0\n"
        );
        assert!(!old.exists() && c.current_audio_owner().is_none());
        assert_eq!(
            starts(),
            first,
            "fallback opened a replacement microphone stream"
        );
        assert_eq!(fs::read(&saved).unwrap(), before);
        prompt(&mut c, 5);
        c.work(Job(6, Action::ConfirmMicrophone(5), 0)).unwrap();
        let after = starts();
        assert_eq!(after.lines().count(), 2);
        assert!(after.starts_with(&first));
        assert!(
            fs::read_to_string(root.path().join("paperx-args"))
                .unwrap()
                .contains("--beat-pulse\n0.5\n")
        );
        assert_eq!(
            c.current_audio_owner().unwrap().audio(),
            Some(AudioMode::Microphone)
        );
        assert_ne!(fs::read(&saved).unwrap(), before);
        if let Some(peer) = peer {
            assert!(peer.exists());
            assert_eq!(monitor_pid(root.path(), "DP-2"), peer);
        }
        assert!(
            c.work(Job(7, Action::ConfirmMicrophone(5), 0))
                .unwrap_err()
                .contains("expired")
        );
        assert_eq!(starts(), after);
    }
}

fn ipc_job(
    c: &mut Controller,
    id: u64,
    action: Action,
    monitor: Option<&str>,
) -> serde_json::Value {
    let (reply, rx) = mpsc::sync_channel(1);
    let _ = c.work_reporting(
        Job(
            id,
            Action::Control(Box::new(action), monitor.map(str::to_owned), reply),
            c.quiet.epoch,
        ),
        &mut |r| {
            if let Some((reply, value)) = r.control_completion {
                reply.send(value).unwrap();
            }
        },
    );
    rx.try_recv().unwrap()
}

#[test]
fn control_resume_restores_running_transient_drop_and_never_reopens_mic() {
    for (independent, target) in [
        (false, None),
        (false, Some("DP-1")),
        (true, None),
        (true, Some("DP-1")),
    ] {
        for mode in [AudioMode::Off, AudioMode::Microphone] {
            let root = tempfile::tempdir().unwrap();
            let mut c = multi_fixture(root.path());
            c.drop_renderer = Some(crate::drop::mock_binary(root.path()));
            let mut p = round8_monitor_drop(mode);
            if !independent && target.is_none() {
                p.selected_output = DisplayTarget::All;
            }
            let apply = if independent {
                c.work(Job(
                    1,
                    monitor_apply(root.path(), "DP-2", "peer", AudioMode::Off, 100, None),
                    0,
                ))
                .unwrap();
                round8_apply_monitor_drop(&p)
            } else {
                Action::ApplyDrop(p)
            };
            let peer = independent.then(|| monitor_pid(root.path(), "DP-2"));
            let result = c.work(Job(2, apply, 0));
            if mode.uses_microphone() {
                assert!(result.unwrap_err().contains("microphone"));
                c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
            } else {
                result.unwrap();
            }
            let saved = c.dir.join(store::PROFILE_FILENAME);
            let before = fs::read(&saved).unwrap();
            let old = drop_pid(root.path());
            assert_eq!(
                ipc_job(&mut c, 4, Action::Resume, target)["message"],
                "Wallpaper is already running."
            );
            c.work(Job(
                5,
                Action::DropLive(
                    independent.then(|| "DP-1".into()),
                    crate::drop::LiveAction::Remash(42),
                ),
                0,
            ))
            .unwrap();
            assert_eq!(drop_pid(root.path()), old);
            let reply = ipc_job(&mut c, 6, Action::Resume, target);
            if mode.uses_microphone() {
                assert_eq!(reply["error"]["code"], crate::control::MIC);
                assert!(old.exists() && drop_pid(root.path()) == old);
                assert!(c.microphone_prompt.is_none());
            } else {
                assert_eq!(reply["ok"], true, "{reply}");
                round8_assert_drop_replaced(root.path(), &old);
            }
            assert_eq!(fs::read(&saved).unwrap(), before);
            if let Some(peer) = peer {
                assert!(peer.exists());
                assert_eq!(monitor_pid(root.path(), "DP-2"), peer);
            }
        }
    }
}

#[test]
fn named_scene_recall_removes_only_its_stale_render_override() {
    let root = tempfile::tempdir().unwrap();
    let mut c = multi_fixture(root.path());
    for (i, key) in ["DP-1", "DP-2"].into_iter().enumerate() {
        let mut action = monitor_apply(
            root.path(),
            key,
            key,
            AudioMode::Off,
            100,
            Some(30 + i as u32),
        );
        let Action::PerMonitor(inner) = &mut action else {
            unreachable!()
        };
        let Action::Apply(_, _, _, _, _, _, _, overrides, _, _) = inner.as_mut() else {
            unreachable!()
        };
        overrides.insert(
            key.into(),
            RenderPreferences {
                fps_cap: Some(30 + i as u32),
                ..Default::default()
            },
        );
        c.work(Job(i as u64 + 1, action, 0)).unwrap();
    }
    let peer = monitor_pid(root.path(), "DP-2");
    let mut scene = c.saved.as_ref().unwrap().profile.clone();
    let WallpaperProfile::Independent {
        assignments,
        overrides,
    } = &mut scene
    else {
        unreachable!()
    };
    overrides.clear();
    assignments.get_mut("DP-1").unwrap().render.fps_cap = Some(22);
    assignments.get_mut("DP-2").unwrap().render.fps_cap = Some(23);
    let reply = ipc_job(&mut c, 3, Action::ApplyScene(scene), Some("DP-1"));
    assert_eq!(reply["ok"], true, "{reply}");
    let saved = store::load(&c.dir).unwrap().unwrap();
    let WallpaperProfile::Independent {
        assignments,
        overrides,
    } = &saved.profile
    else {
        unreachable!()
    };
    assert!(!overrides.contains_key("DP-1"));
    assert_eq!(overrides["DP-2"].fps_cap, Some(31));
    assert_eq!(assignments["DP-1"].render.fps_cap, Some(22));
    assert_eq!(assignments["DP-2"].render.fps_cap, Some(31));
    let target = monitor_pid(root.path(), "DP-1");
    assert!(
        fs::read_to_string(target.join("cmdline"))
            .unwrap()
            .contains("--frame-rate\x0022\0")
    );
    assert_eq!(
        c.active
            .named()
            .find(|(key, _)| *key == "DP-1")
            .unwrap()
            .1
            .applied
            .render
            .fps_cap,
        Some(22)
    );
    assert!(peer.exists());
    assert_eq!(monitor_pid(root.path(), "DP-2"), peer);
}

#[test]
fn control_worker_refuses_microphone_from_current_disk_and_rechecks_quiet_epoch() {
    let root = tempfile::tempdir().unwrap();
    let mut c = quiet_fixture(root.path());
    c.work(Job(1, audio_apply(root.path(), AudioMode::Off, 100), 0))
        .unwrap();
    let original = c.saved.clone().unwrap();
    let mut mic = original.profile.single().unwrap().clone();
    let store::Engine::PaperToy { audio, .. } = &mut mic.engine else {
        unreachable!()
    };
    audio.mode = AudioMode::Microphone;
    let control = |c: &mut Controller, id, action, epoch| {
        let (reply, receiver) = mpsc::sync_channel(1);
        let mut completion = None;
        let _ = c.work_reporting(
            Job(id, Action::Control(Box::new(action), None, reply), epoch),
            &mut |r| {
                if let Some((reply, value)) = r.control_completion {
                    reply.send(value).unwrap();
                    completion = Some(());
                }
            },
        );
        assert_eq!(completion, Some(()));
        receiver.try_recv().unwrap()
    };
    for (id, action) in [
        (2, Action::ApplyScene(mic.clone().into())),
        (
            3,
            Action::PlaylistNext(Box::new(Action::ApplyScene(mic.clone().into())), false),
        ),
    ] {
        let result = control(&mut c, id, action, 0);
        assert_eq!(result["error"]["code"], crate::control::MIC);
        assert!(c.active.is_running() && c.microphone_prompt.is_none());
        assert_eq!(c.saved.as_ref(), Some(&original));
    }
    c.work(Job(4, Action::Pause, 0)).unwrap();
    // The command arrives with the UI's old silent saved state. The worker
    // must re-read the disk under the playback gate, not trust that state.
    let mic = store::save_wallpaper(&c.dir, Some(&original), &mic.into()).unwrap();
    let result = control(&mut c, 5, Action::Resume, 0);
    assert_eq!(result["error"]["code"], crate::control::MIC);
    assert!(!c.active.is_running() && c.microphone_prompt.is_none());
    assert_eq!(c.saved.as_ref().unwrap().revision, mic);
    crate::quiet::set_enabled(&c.dir, true).unwrap();
    let result = control(&mut c, 6, Action::ApplyScene(original.profile.clone()), 0);
    assert_eq!(result["error"]["code"], "QuietOn");
    let quiet = c.dir.join(crate::quiet::FILENAME);
    fs::remove_file(&quiet).unwrap();
    symlink("/missing", &quiet).unwrap();
    let result = control(&mut c, 7, Action::Resume, 0);
    assert_eq!(result["error"]["code"], "QuietUnavailable");
    assert!(!c.active.is_running() && c.microphone_prompt.is_none());
}

#[test]
fn active_osc_port_rejects_conflicting_wallpaper_before_replacing_it() {
    let root = tempfile::tempdir().unwrap();
    let mut c = quiet_fixture(root.path());
    c.work(Job(1, audio_apply(root.path(), AudioMode::Off, 100), 0))
        .unwrap();
    let old = c.saved.clone().unwrap();
    let mut colliding = old.profile.single().unwrap().clone();
    let store::Engine::PaperToy { audio, .. } = &mut colliding.engine else {
        unreachable!()
    };
    audio.beat_clock.enabled = true;
    audio.beat_clock.port = 41921;
    c.performance_port.store(41921, Ordering::Release);
    assert_eq!(
        c.work(Job(2, Action::ApplyScene(colliding.clone().into()), 0))
            .unwrap_err(),
        crate::performance::PORT_CONFLICT
    );
    assert_eq!(c.saved.as_ref(), Some(&old));
    assert!(c.active.is_running());
    c.performance_port.store(0, Ordering::Release);
    assert_ne!(
        c.work(Job(3, Action::ApplyScene(colliding.into()), 0))
            .err()
            .as_deref(),
        Some(crate::performance::PORT_CONFLICT)
    );
}

fn monitor_apply(
    root: &Path,
    output: &str,
    source: &str,
    audio: AudioMode,
    brightness: u8,
    fps: Option<u32>,
) -> Action {
    let path = root.join(format!("{output}.glsl"));
    fs::write(&path, source).unwrap();
    Action::PerMonitor(Box::new(Action::Apply(
        ShaderSource::Library(path),
        DisplayTarget::Named(output.into()),
        RenderPreferences {
            fps_cap: fps,
            ..Default::default()
        },
        audio,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        brightness,
    )))
}

fn multi_fixture(root: &Path) -> Controller {
    fs::write(root.join("multi-monitor"), "").unwrap();
    fs::write(root.join("params"), "").unwrap();
    fs::write(root.join("meter"), "").unwrap();
    let c = quiet_fixture(root);
    c.topology
        .publish(["DP-1".into(), "DP-2".into(), "DP-3".into()]);
    c
}

#[test]
fn control_pauses_resumes_and_recalls_only_the_requested_monitor() {
    let root = tempfile::tempdir().unwrap();
    let mut c = multi_fixture(root.path());
    for (i, key) in ["DP-1", "DP-2"].into_iter().enumerate() {
        c.work(Job(
            i as u64 + 1,
            monitor_apply(root.path(), key, key, AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
    }
    let original = c.saved.clone().unwrap();
    let peer = monitor_pid(root.path(), "DP-2");
    let first = monitor_pid(root.path(), "DP-1");
    let targeted = |c: &mut Controller, id, action| {
        let (reply, _) = mpsc::sync_channel(1);
        c.work(Job(
            id,
            Action::Control(Box::new(action), Some("DP-1".into()), reply),
            0,
        ))
        .unwrap();
    };
    targeted(&mut c, 3, Action::Pause);
    assert!(!first.exists() && peer.exists());
    assert_eq!(c.active.named().count(), 1);
    assert_eq!(c.saved.as_ref(), Some(&original));
    targeted(&mut c, 4, Action::Resume);
    assert!(monitor_pid(root.path(), "DP-1").exists() && peer.exists());
    assert_eq!(c.active.named().count(), 2);
    assert_eq!(c.saved.as_ref(), Some(&original));

    let mut scene = original.profile.clone();
    let WallpaperProfile::Independent { assignments, .. } = &mut scene else {
        unreachable!()
    };
    for assignment in assignments.values_mut() {
        assignment.render.fps_cap = Some(22);
    }
    targeted(&mut c, 5, Action::ApplyScene(scene));
    let WallpaperProfile::Independent { assignments, .. } = &c.saved.as_ref().unwrap().profile
    else {
        unreachable!()
    };
    assert_eq!(assignments["DP-1"].render.fps_cap, Some(22));
    assert_eq!(assignments["DP-2"].render.fps_cap, None);
    assert_eq!(monitor_pid(root.path(), "DP-2"), peer);
}

fn monitor_pid(root: &Path, output: &str) -> PathBuf {
    Path::new("/proc").join(fs::read_to_string(root.join(format!("pid-{output}"))).unwrap())
}

#[test]
fn unrelated_monitor_report_does_not_mask_same_clock_relock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    let a = DisplayTarget::Named("DP-1".into());
    let Action::PerMonitor(mut clock_apply) =
        monitor_apply(root, "DP-1", "one", AudioMode::Off, 100, None)
    else {
        unreachable!()
    };
    let Action::Apply(_, _, _, _, _, _, beat_clock, _, _, _) = clock_apply.as_mut() else {
        unreachable!()
    };
    beat_clock.enabled = true;
    let port = beat_clock.port;
    c.work(Job(1, Action::PerMonitor(clock_apply), 0)).unwrap();
    c.work(Job(
        2,
        monitor_apply(root, "DP-2", "two", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    let first = monitor_pid(root, "DP-1");
    let locked = ClockState::Locked {
        bpm_centi: 12825,
        playing: false,
    };
    let set = |c: &mut Controller, state| {
        let ActiveSet::Independent(slots) = &mut c.active else {
            unreachable!()
        };
        slots
            .get_mut("DP-1")
            .unwrap()
            .renderer
            .papertoy_mut()
            .unwrap()
            .set_clock_state_for_test(state);
    };
    set(&mut c, locked);
    c.next_clock_sample = Instant::now();
    assert_eq!(
        c.idle_clock(2).unwrap().clock_status,
        [(a.clone(), port, locked)]
    );

    // The unrelated Apply reports the delay before any idle sample observes it.
    set(&mut c, ClockState::Delayed);
    c.work(Job(
        3,
        monitor_apply(root, "DP-2", "two", AudioMode::Off, 90, None),
        0,
    ))
    .unwrap();
    let full = c.report(3, String::new(), false);
    assert!(!full.clock_only);
    assert_eq!(full.clock_status, [(a.clone(), port, ClockState::Delayed)]);
    assert_eq!(monitor_pid(root, "DP-1"), first);

    set(&mut c, locked);
    c.next_clock_sample = Instant::now();
    let recovered = c
        .idle_clock(3)
        .expect("same-tempo relock must replace the full report's delay");
    assert!(recovered.clock_only);
    assert_eq!(recovered.clock_status, [(a, port, locked)]);
}

#[test]
fn wallpaper_feed_flag_for_shared_and_independent_normal_and_prepared_starts() {
    for independent in [false, true] {
        for support in [None, Some(false), Some(true)] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let mut c = if independent {
                multi_fixture(root)
            } else {
                quiet_fixture(root)
            };
            let feed_dir = root.join("feed with spaces");
            c.wallpaper_feed = support.map(|_| wire::WallpaperFeed::new(feed_dir.clone()));
            let (shebang, mock) = include_str!("mock_renderer.py").split_once('\n').unwrap();
            fs::write(
                &c.bin,
                format!(
                    "{shebang}
import sys
from pathlib import Path
if sys.argv[1:] == ['--help']:
    with Path(__file__).with_name('probes').open('a') as f:
        print('help', file=f)
    print({help:?})
    sys.exit(0)
{mock}",
                    help = if support == Some(true) {
                        "--feed-dir <dir>"
                    } else {
                        "--no-audio"
                    },
                ),
            )
            .unwrap();
            let apply = || {
                if independent {
                    monitor_apply(root, "DP-1", "test", AudioMode::Off, 100, None)
                } else {
                    audio_apply(root, AudioMode::Off, 100)
                }
            };
            let check_child = |c: &Controller| {
                assert!(c.active.is_running());
                let argv = fs::read_to_string(root.join("argv")).unwrap();
                let args: Vec<_> = argv.lines().collect();
                let mut expected = if independent {
                    vec!["--no-audio", "--output", "DP-1"]
                } else {
                    vec!["--all-displays", "--no-audio"]
                };
                if support == Some(true) {
                    expected.extend(["--feed-dir", feed_dir.to_str().unwrap()]);
                }
                assert_eq!(args, expected);
            };
            c.work(Job(1, apply(), 0)).unwrap();
            check_child(&c);
            c.work(Job(2, Action::SetQuiet(true), 0)).unwrap();
            assert!(!c.active.is_running());
            c.work(Job(3, apply_from_quiet(apply()), c.quiet.epoch))
                .unwrap();
            check_child(&c);
            c.work(Job(4, Action::Pause, c.quiet.epoch)).unwrap();
            c.work(Job(5, Action::Resume, c.quiet.epoch)).unwrap();
            check_child(&c);
            let probes = root.join("probes");
            if support.is_some() {
                assert_eq!(fs::read_to_string(probes).unwrap(), "help\n");
            } else {
                assert!(!probes.exists());
            }
        }
    }
}

#[test]
fn round_six_clock_port_conflict_does_not_start_or_replace_a_monitor() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    let make = |output: &str, source: &str, port| {
        let path = root.join(format!("{source}.glsl"));
        fs::write(&path, source).unwrap();
        Action::PerMonitor(Box::new(Action::Apply(
            ShaderSource::Library(path),
            DisplayTarget::Named(output.into()),
            Default::default(),
            AudioMode::Off,
            AudioRecipe::VignettePulse,
            Default::default(),
            store::BeatClockSettings {
                enabled: true,
                port,
            },
            Default::default(),
            None,
            100,
        )))
    };
    c.work(Job(1, make("DP-1", "one", 41920), 0)).unwrap();
    let first = monitor_pid(root, "DP-1");
    assert!(c.current_audio_owner().is_none());
    assert!(
        c.work(Job(2, make("DP-2", "two", 41920), 0))
            .unwrap_err()
            .contains("unique across monitors")
    );
    assert!(!root.join("pid-DP-2").exists() && first.exists());
    assert_eq!(store::load(&c.dir).unwrap().unwrap().revision, 1);
    c.work(Job(3, make("DP-2", "two", 41921), 0)).unwrap();
    let second = monitor_pid(root, "DP-2");
    assert!(first.exists() && second.exists() && c.current_audio_owner().is_none());
    let mut scene = c.saved.as_ref().unwrap().profile.clone();
    let store::WallpaperProfile::Independent { assignments, .. } = &mut scene else {
        unreachable!()
    };
    for (key, new_port) in [("DP-1", 41921), ("DP-2", 41920)] {
        let store::Engine::PaperToy { audio, .. } = &mut assignments.get_mut(key).unwrap().engine
        else {
            unreachable!()
        };
        audio.beat_clock.port = new_port;
    }
    c.work(Job(4, Action::ApplyScene(scene.clone()), 0))
        .unwrap();
    assert!(!first.exists() && !second.exists());
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, scene);
    assert!(c.current_audio_owner().is_none());
    c.work(Job(5, Action::SetQuiet(true), 0)).unwrap();
    assert!(!monitor_pid(root, "DP-1").exists() && !monitor_pid(root, "DP-2").exists());
}

#[test]
fn round_six_drop_blend_uses_live_control_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.drop_renderer = Some(crate::drop::mock_binary(root));
    let mut profile = crate::drop::fixture();
    c.work(Job(1, Action::ApplyDrop(profile.clone()), 0))
        .unwrap();
    let pid = drop_pid(root);
    let blend = |p: &mut ConfirmedProfile, mode| {
        let store::Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.blend_mode = mode;
    };
    blend(&mut profile, store::DropBlend::RingBurst);
    c.work(Job(2, Action::ApplyDrop(profile.clone()), 0))
        .unwrap();
    assert_eq!(drop_pid(root), pid);
    let before = c.saved.clone().unwrap();
    let profile_dir = c.dir.clone();
    blend(&mut profile, store::DropBlend::WaveWipe);
    let error = c
        .work_reporting(
            Job(3, Action::ApplyDrop(profile.clone()), 0),
            &mut |report| {
                if report.text == "Saving wallpaper…" {
                    store::save_wallpaper(&profile_dir, Some(&before), &before.profile).unwrap();
                }
            },
        )
        .unwrap_err();
    assert!(error.contains("changed"), "{error}");
    assert_eq!(drop_pid(root), pid);
    let log = fs::read_to_string(root.join("drop-control")).unwrap();
    assert_eq!(
        log.lines()
            .map(|line| line.split_once(' ').unwrap().1)
            .collect::<Vec<_>>(),
        [
            "BLEND 1 ring-burst",
            "BLEND 2 wave-wipe",
            "BLEND 3 ring-burst"
        ]
    );

    let mut legacy = crate::drop::fixture();
    // Use a separate controller/fixture for the old renderer so the mock can
    // also enforce the existing no-overlap startup rule.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bin = crate::drop::mock_binary(root);
    let old = legacy.clone();
    let mut renderer =
        crate::drop::DropRenderer::start(&bin, &old, &AtomicBool::new(false), || Ok(()), false)
            .unwrap()
            .unwrap();
    fs::write(root.join("drop-legacy-blend"), "").unwrap();
    blend(&mut legacy, store::DropBlend::Screen);
    renderer.update(&old, &legacy, || Ok(())).unwrap();
    let log = fs::read_to_string(root.join("drop-control")).unwrap();
    assert!(log.contains("BLEND 1 screen") && log.contains("FX 2 blend=screen"));
}

#[test]
fn monitor_apply_is_surgical_for_trials_replacement_rejection_and_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    for (id, target, source) in [(1, "DP-1", "one"), (2, "DP-2", "two")] {
        c.work(Job(
            id,
            monitor_apply(root, target, source, AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
    }
    let original = monitor_pid(root, "DP-1");
    let peer = monitor_pid(root, "DP-2");
    let peer_log = root.join("operations-DP-2");
    let before = fs::read(&peer_log).ok();
    for (id, source, brightness) in [(3, "three", 100), (4, "three", 75), (5, "four", 63)] {
        c.work(Job(
            id,
            monitor_apply(root, "DP-1", source, AudioMode::Off, brightness, None),
            0,
        ))
        .unwrap();
        assert_eq!(monitor_pid(root, "DP-1"), original);
        assert_eq!(monitor_pid(root, "DP-2"), peer);
        assert_eq!(fs::read(&peer_log).ok(), before);
    }
    let log = fs::read_to_string(root.join("operations-DP-1")).unwrap();
    let ops = log
        .lines()
        .map(|line| line.split_whitespace().nth(1).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ops, ["1", "2", "4", "2", "5", "2"]);
    let saved_before_rejection = c.saved.clone();
    assert!(
        c.work(Job(
            6,
            monitor_apply(root, "DP-1", "reject", AudioMode::Off, 63, None),
            0
        ))
        .is_err()
    );
    assert_eq!(c.saved, saved_before_rejection);
    assert_eq!(monitor_pid(root, "DP-1"), original);
    c.work(Job(
        7,
        monitor_apply(root, "DP-1", "four", AudioMode::Off, 63, Some(31)),
        0,
    ))
    .unwrap();
    let replacement = monitor_pid(root, "DP-1");
    assert_ne!(replacement, original);
    assert!(!original.exists());

    // Change only the revision while the writer holds its lock (after a
    // trial READY but before CAS), using the same race harness as legacy tests.
    let disk = c.dir.join(store::PROFILE_FILENAME);
    let saved = c.saved.clone().unwrap();
    let peer_bytes = fs::read_to_string(&disk).unwrap().replace(
        &format!("revision = {}", saved.revision),
        &format!("revision = {}", saved.revision + 1),
    );
    let mut raced = false;
    let error = c
        .work_reporting(
            Job(
                8,
                monitor_apply(root, "DP-1", "five", AudioMode::Off, 63, Some(31)),
                0,
            ),
            &mut |report| {
                if report.text == "Saving wallpaper…" {
                    fs::write(&disk, &peer_bytes).unwrap();
                    raced = true;
                }
            },
        )
        .unwrap_err();
    assert!(raced && error.contains("changed"), "{error}");
    assert_eq!(fs::read_to_string(&disk).unwrap(), peer_bytes);
    assert_eq!(monitor_pid(root, "DP-1"), replacement);
    assert!(
        fs::read_to_string(root.join("operations-DP-1"))
            .unwrap()
            .ends_with(" 3 8\n")
    );
    assert_eq!(monitor_pid(root, "DP-2"), peer);
    assert_eq!(fs::read(&peer_log).ok(), before);

    // Retry must inspect the conflicting record, never start or retune it.
    let (jobs, inbox) = mpsc::sync_channel(1);
    let mut ui = crate::settings::Settings {
        worker: Some(jobs),
        generation: 8,
        ..Default::default()
    };
    ui.report(c.report(8, error, false));
    assert!(ui.retry && c.recovery && c.defer_restore && c.waiting.is_none());
    assert!(
        c.work(Job(9, Action::Resume, 0))
            .unwrap_err()
            .contains("Inspect")
    );
    ui.send(Action::Retry);
    assert!(monitor_ui_step(&mut c, &mut ui, &inbox).contains("inspected"));
    assert!(!ui.retry && !c.recovery && c.defer_restore);
    assert_eq!(monitor_pid(root, "DP-1"), replacement);
    assert_eq!(fs::read(&peer_log).ok(), before);
    ui.send(Action::Pause);
    monitor_ui_step(&mut c, &mut ui, &inbox);
    assert!(!replacement.exists() && !peer.exists());
    ui.send(Action::Resume);
    assert!(monitor_ui_step(&mut c, &mut ui, &inbox).contains("2 running"));
    assert_eq!(fs::read_to_string(&disk).unwrap(), peer_bytes);
}

fn monitor_ui_step(
    c: &mut Controller,
    ui: &mut crate::settings::Settings,
    inbox: &mpsc::Receiver<Job>,
) -> String {
    let job = inbox
        .try_recv()
        .expect("Settings queued the requested action");
    let id = job.0;
    let text = c
        .work_reporting(job, &mut |r| ui.report(r))
        .unwrap_or_else(|e| e);
    ui.report(c.report(id, text.clone(), false));
    text
}

#[test]
fn monitor_shared_milkdrop_cancellation_reaps_independent_capture_before_quiet_io() {
    use crate::settings::Settings;
    for (quiet, fail_quiet) in [(false, false), (true, false), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("mock-recorder"), "").unwrap();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        c.work(Job(
            1,
            monitor_apply(root, "DP-1", "visual", AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
        assert!(
            c.work(Job(
                2,
                monitor_apply(root, "DP-2", "mic", AudioMode::Microphone, 100, None),
                0
            ))
            .is_err()
        );
        c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
        let recorder =
            Path::new("/proc").join(fs::read_to_string(root.join("recorder-pid")).unwrap());
        let pids = [
            monitor_pid(root, "DP-1"),
            monitor_pid(root, "DP-2"),
            recorder,
        ];
        let disk = c.dir.join(store::PROFILE_FILENAME);
        let saved = fs::read(&disk).unwrap();
        if quiet {
            let pids = pids.clone();
            c.before_quiet_publication = Some(Box::new(move |dir| {
                assert!(
                    pids.iter().all(|p| !p.exists()),
                    "capture survived until Quiet persistence"
                );
                if fail_quiet {
                    fs::create_dir(dir.join(".quiet-mode.lock")).unwrap();
                }
            }));
        }
        let deck = root.join("blocked.milk");
        fs::write(&deck, "").unwrap();
        let (entered, held) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        c.before_preset_metadata = Some(Box::new(move |_| {
            entered.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
        let (jobs, inbox) = mpsc::sync_channel(1);
        let (emit, reports) = mpsc::channel();
        let mut ui = Settings {
            worker: Some(jobs),
            generation: 3,
            ..Default::default()
        };
        ui.report(c.report(3, String::new(), false));
        let worker = std::thread::spawn(move || {
            c.run(inbox, |r| {
                let _ = emit.send(r);
            })
        });
        ui.send(Action::ApplyDrop(drop_with_deck_b(&deck)));
        held.recv_timeout(Duration::from_secs(3)).unwrap();
        ui.report(reports.recv_timeout(Duration::from_secs(1)).unwrap());
        assert_eq!(ui.live_microphone(), Some(AudioMode::Microphone));
        assert!(pids.iter().all(|p| p.exists()));
        ui.send(if quiet {
            Action::SetQuiet(true)
        } else {
            Action::Pause
        });
        let r = reports.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(r.playback, Playback::Paused);
        assert_eq!(
            r.quiet,
            if quiet && !fail_quiet {
                Quiet::On
            } else {
                Quiet::Off
            }
        );
        assert!(
            !fail_quiet || r.text.contains("Could not save Quiet"),
            "{}",
            r.text
        );
        ui.report(r);
        assert!(ui.live_microphone().is_none() && pids.iter().all(|p| !p.exists()));
        assert!(!root.join("drop-pid").exists());
        assert_eq!(fs::read(&disk).unwrap(), saved);
        release.send(()).unwrap();
        drop(ui);
        worker.join().unwrap();
    }
}

#[test]
fn monitor_failed_transition_does_not_restart_an_inspected_shared_peer_record() {
    for peer_changed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
            .unwrap();
        let shared = monitor_pid(root, "_shared");
        let prior = c.saved.clone().unwrap();
        if peer_changed {
            let peer = with_source(prior.profile.single().unwrap(), "unplayed peer Y");
            store::save_confirmed(&c.dir, Some(&prior), &peer).unwrap();
            c.work(Job(2, Action::LoadDraft, 0)).unwrap();
            assert!(shared.exists() && !c.renderer_matches_saved);
        }
        fs::write(root.join("fail-start-DP-1"), "").unwrap();
        let error = c
            .work(Job(
                3,
                monitor_apply(root, "DP-1", "failed transition", AudioMode::Off, 100, None),
                0,
            ))
            .unwrap_err();
        assert!(!shared.exists());
        if peer_changed {
            assert!(error.contains("no wallpaper was restarted"), "{error}");
            assert!(!c.active.is_running() && c.paused && c.retry);
            assert_eq!(monitor_pid(root, "_shared"), shared);
            assert_eq!(fs::read(root.join("source")).unwrap(), b"failed transition");
        } else {
            assert!(c.active.is_running());
            assert_eq!(fs::read(root.join("source")).unwrap(), b"music");
        }
    }
}

#[test]
fn monitor_writer_panic_and_uncertain_sync_require_retry_inspection_before_resume() {
    for uncertain in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.work(Job(
            1,
            monitor_apply(root, "DP-1", "old", AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
        let old = monitor_pid(root, "DP-1");
        let _hook = if uncertain {
            store::test_hooks::before_next_directory_sync(&c.dir, || {
                Err(io::Error::other("injected sync error"))
            })
        } else {
            store::test_hooks::before_next_replace(&c.dir, || panic!("injected writer panic"))
        };
        let error = c
            .work(Job(
                2,
                monitor_apply(root, "DP-1", "new", AudioMode::Off, 100, None),
                0,
            ))
            .unwrap_err();
        let disk = fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap();
        let gate = c.playback_gate().unwrap();
        assert!(recovery::read(gate.directory()).unwrap().is_some());
        drop(gate);
        assert!(error.contains("Recovery needed") && c.recovery && c.defer_restore && c.retry);
        assert!(!old.exists() && !c.active.is_running() && c.paused);
        assert!(
            c.work(Job(3, Action::Resume, 0))
                .unwrap_err()
                .contains("Inspect")
        );
        c.work(Job(4, Action::Retry, 0)).unwrap();
        assert!(!c.recovery && !c.retry && c.defer_restore && !c.active.is_running());
        c.work(Job(5, Action::Resume, 0)).unwrap();
        assert_eq!(
            fs::read(root.join("source")).unwrap(),
            if uncertain { b"new" } else { b"old" }
        );
        assert_eq!(fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap(), disk);
    }
}

#[test]
fn monitor_resume_replaces_a_changed_live_slot_without_leaving_a_trial() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.work(Job(
        1,
        monitor_apply(root, "DP-1", "old", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    let old = monitor_pid(root, "DP-1");
    let previous = c.saved.clone().unwrap();
    let mut peer = previous.profile.clone();
    let WallpaperProfile::Independent { assignments, .. } = &mut peer else {
        panic!()
    };
    let assignment = assignments.get_mut("DP-1").unwrap();
    assignment.engine = with_source(&assignment.launch("DP-1"), "new confirmed").engine;
    store::save_wallpaper(&c.dir, Some(&previous), &peer).unwrap();
    let disk = c.dir.join(store::PROFILE_FILENAME);
    let bytes = fs::read(&disk).unwrap();
    c.work(Job(2, Action::Resume, 0)).unwrap();
    assert!(!old.exists() && !root.join("operations-DP-1").exists());
    assert_eq!(fs::read(&disk).unwrap(), bytes);
    assert_eq!(fs::read(root.join("source")).unwrap(), b"new confirmed");
    c.work(Job(
        3,
        monitor_apply(root, "DP-1", "subsequent", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    assert!(
        fs::read_to_string(root.join("operations-DP-1"))
            .unwrap()
            .ends_with(" 2 3\n")
    );
}

#[test]
fn monitor_blocked_save_reaps_edited_output_or_untouched_audio_owner() {
    for lost in ["DP-1", "DP-2"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.work(Job(
            1,
            monitor_apply(root, "DP-1", "old", AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
        c.work(Job(
            2,
            monitor_apply(
                root,
                "DP-2",
                "capture",
                AudioMode::SystemPlayback,
                100,
                None,
            ),
            0,
        ))
        .unwrap();
        let lost_pid = monitor_pid(root, lost);
        let peer = if lost == "DP-1" { "DP-2" } else { "DP-1" };
        let peer_pid = monitor_pid(root, peer);
        let (entered, at_write) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let _hook = store::test_hooks::before_next_replace(&c.dir, move || {
            entered.send(()).unwrap();
            hold.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(())
        });
        let prior = c.saved.clone().unwrap().revision;
        let disk = c.dir.join(store::PROFILE_FILENAME);
        let bytes = fs::read(&disk).unwrap();
        let action = monitor_apply(root, "DP-1", "edited", AudioMode::Off, 100, None);
        std::thread::scope(|scope| {
            let (emit, reports) = mpsc::channel();
            let controller = &mut c;
            let worker = scope.spawn(move || {
                controller.work_reporting(Job(3, action, 0), &mut |r| emit.send(r).unwrap())
            });
            at_write.recv_timeout(Duration::from_secs(3)).unwrap();
            let pid = lost_pid
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(unsafe { libc::kill(pid, libc::SIGUSR1) }, 0);
            let report = loop {
                let r = reports.recv_timeout(Duration::from_secs(2)).unwrap();
                if r.text.contains("Wallpaper stopped on") {
                    break r;
                }
            };
            assert!(!lost_pid.exists() && peer_pid.exists());
            assert_eq!(report.running_outputs, BTreeSet::from([peer.to_owned()]));
            assert_eq!(
                report.audio_output.as_deref(),
                (lost == "DP-1").then_some("DP-2")
            );
            assert_eq!(report.meter_renderer.is_some(), lost == "DP-1");
            assert!(report.save_progress && report.save_stop.is_some());
            assert_eq!(
                fs::read(&disk).unwrap(),
                bytes,
                "writer has not committed yet"
            );
            assert!(!root.join("operations-DP-2").exists());
            release.send(()).unwrap();
            assert!(worker.join().unwrap().unwrap().contains("1 running"));
        });
        assert_eq!(c.saved.as_ref().unwrap().revision, prior + 1);
        assert_eq!(c.confirmed_apply, Some(3));
        assert!(!lost_pid.exists() && peer_pid.exists());
        assert!(
            c.watch_independent().is_none(),
            "a renderer failure alone is not a reconnect"
        );
        assert!(!root.join("operations-DP-2").exists());
    }
}

#[test]
fn monitor_reconnect_survives_busy_gate_and_open_microphone_prompt() {
    for prompt in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        let all = || ["DP-1".into(), "DP-2".into(), "DP-3".into()];
        for (id, key) in [(1, "DP-1"), (2, "DP-2"), (3, "DP-3")] {
            c.work(Job(
                id,
                monitor_apply(root, key, key, AudioMode::Off, 100, None),
                0,
            ))
            .unwrap();
        }
        let first = monitor_pid(root, "DP-1");
        let peer = monitor_pid(root, "DP-2");
        let unrelated = monitor_pid(root, "DP-3");
        c.remove_slot("DP-3"); // A failure, not a connector disconnect.
        if prompt {
            assert!(
                c.work(Job(
                    4,
                    monitor_apply(root, "DP-2", "mic", AudioMode::Microphone, 100, None),
                    0
                ))
                .is_err()
            );
            assert!(c.microphone_prompt.is_some());
        }
        let busy = (!prompt).then(|| c.playback_gate().unwrap());
        // Both topology updates can arrive before the worker samples them.
        c.topology.publish(["DP-2".into(), "DP-3".into()]);
        c.topology.publish(all());
        assert!(c.watch_independent().unwrap().contains("stopped on DP-1"));
        assert!(!first.exists() && peer.exists() && !unrelated.exists());
        assert!(c.pending_reconnect.contains("DP-1"));
        assert!(c.watch_independent().is_none());
        drop(busy);
        if prompt {
            c.work(Job(5, Action::CancelMicrophone, 0)).unwrap();
        }
        assert!(
            c.watch_independent()
                .unwrap()
                .contains("Restored wallpaper on DP-1")
        );
        assert_ne!(monitor_pid(root, "DP-1"), first);
        assert_eq!(monitor_pid(root, "DP-2"), peer);
        assert_eq!(monitor_pid(root, "DP-3"), unrelated);
        assert_eq!(c.saved.as_ref().unwrap().revision, 3);
    }
}

#[test]
fn monitor_unrelated_apply_keeps_visible_peer_meter_enabled_in_the_event_loop() {
    use crate::settings::Settings;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.work(Job(
        1,
        monitor_apply(root, "DP-1", "old", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    c.work(Job(
        2,
        monitor_apply(
            root,
            "DP-2",
            "capture",
            AudioMode::SystemPlayback,
            100,
            None,
        ),
        0,
    ))
    .unwrap();
    let renderer = c.meter_renderer().unwrap();
    let peer = monitor_pid(root, "DP-2");
    let demand = c.meter_demand();
    let (jobs, inbox) = mpsc::sync_channel(1);
    let (emit, reports) = mpsc::channel();
    let mut ui = Settings {
        worker: Some(jobs),
        generation: 2,
        live_meter: demand.clone(),
        window_open: true,
        meter_window_visible: true,
        meter_panel_visible: true,
        live_meter_opt_in: true,
        ..Default::default()
    };
    ui.report(c.report(2, String::new(), false));
    let worker = std::thread::spawn(move || {
        c.run(inbox, |r| {
            let _ = emit.send(r);
        })
    });
    let codes = || {
        fs::read_to_string(root.join("meter-operations"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.as_bytes()[0])
            .collect::<Vec<_>>()
    };
    let wait = |check: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !check() {
            assert!(Instant::now() < deadline, "meter operations: {:?}", codes());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&|| codes().starts_with(b"67"));
    let ticket = demand.ticket(renderer);
    ui.send(monitor_apply(
        root,
        "DP-1",
        "edited",
        AudioMode::Off,
        76,
        None,
    ));
    assert!(ticket.is_some() && demand.ticket(renderer) == ticket);
    loop {
        let r = reports.recv_timeout(Duration::from_secs(3)).unwrap();
        let settled = r.confirmed_apply == Some(3);
        ui.report(r);
        assert_eq!(demand.ticket(renderer), ticket);
        if settled {
            break;
        }
    }
    let last = codes().len();
    wait(&|| codes().len() > last);
    let ops = codes();
    assert_eq!(ops.iter().filter(|&&op| op == b'6').count(), 1);
    assert!(!ops.contains(&b'8'));
    assert_eq!(monitor_pid(root, "DP-2"), peer);
    ui.set_meter_window_visible(false);
    wait(&|| codes().last() == Some(&b'8'));
    assert!(demand.ticket(renderer).is_none());
    drop(ui);
    worker.join().unwrap();
}

#[test]
fn monitor_copied_shader_rebinds_only_the_submitted_draft_to_its_destination() {
    use crate::settings::{BrightnessDraft, Settings};
    for newer_source in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.work(Job(
            1,
            monitor_apply(root, "DP-1", "original A", AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
        let (jobs, inbox) = mpsc::sync_channel(1);
        let mut ui = Settings {
            worker: Some(jobs),
            generation: 1,
            outputs: vec!["DP-1".into(), "DP-2".into()],
            ..Default::default()
        };
        ui.report(c.report(1, String::new(), false));
        ui.edit_monitor("DP-2".into());
        ui.copy_monitor("DP-1".into());
        assert_eq!(ui.confirmed_output.as_deref(), Some("DP-1"));
        ui.apply_draft(None);
        if newer_source {
            ui.choose_shader(root.join("a newer draft.glsl"));
        }
        monitor_ui_step(&mut c, &mut ui, &inbox);
        assert_eq!(
            ui.confirmed_output.as_deref(),
            (!newer_source).then_some("DP-2")
        );
        let b = c.saved.as_ref().unwrap().profile.clone();
        if newer_source {
            assert_eq!(
                ui.draft.as_deref(),
                Some(root.join("a newer draft.glsl").as_path())
            );
            assert!(ui.confirmed_shader.is_none());
            continue;
        }
        ui.send(monitor_apply(
            root,
            "DP-1",
            "replacement A",
            AudioMode::Off,
            100,
            None,
        ));
        monitor_ui_step(&mut c, &mut ui, &inbox);
        ui.send(Action::RemoveAssignment("DP-1".into()));
        monitor_ui_step(&mut c, &mut ui, &inbox);
        ui.brightness = BrightnessDraft(rune::TextEdit::new("62"));
        ui.apply_draft(None);
        monitor_ui_step(&mut c, &mut ui, &inbox);
        let WallpaperProfile::Independent {
            assignments: original,
            ..
        } = b
        else {
            panic!()
        };
        let WallpaperProfile::Independent { assignments, .. } = &c.saved.as_ref().unwrap().profile
        else {
            panic!()
        };
        let store::Engine::PaperToy {
            content,
            brightness,
            ..
        } = &assignments["DP-2"].engine
        else {
            panic!()
        };
        let store::Engine::PaperToy {
            content: copied, ..
        } = &original["DP-2"].engine
        else {
            panic!()
        };
        assert_eq!(content, copied);
        assert_eq!(*brightness, 62);
        assert!(!assignments.contains_key("DP-1"));
    }
}

#[test]
fn monitor_shared_brightness_uses_only_an_exact_saved_shader_after_leaving_independent() {
    use crate::settings::{BrightnessDraft, Settings};
    for (deleted, matches) in [(false, true), (true, true), (true, false)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.topology.publish(["DP-1".into(), "DP-2".into()]);
        c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
            .unwrap();
        let source = root.join("music.glsl");
        let (jobs, inbox) = mpsc::sync_channel(1);
        let mut ui = Settings {
            worker: Some(jobs),
            generation: 1,
            outputs: vec!["DP-1".into(), "DP-2".into()],
            ..Default::default()
        };
        ui.send(Action::LoadDraft);
        monitor_ui_step(&mut c, &mut ui, &inbox);
        assert_eq!(ui.confirmed_shader.as_ref(), Some(&source));
        ui.edit_monitor("DP-1".into());
        if matches {
            if deleted {
                fs::remove_file(&source).unwrap();
            }
            ui.send(Action::CopyShared);
            assert!(monitor_ui_step(&mut c, &mut ui, &inbox).contains("2 running"));
            ui.copy_monitor("DP-2".into());
        } else {
            // The same path is not enough: the only assignment contains
            // different bytes, which must not be used for the old draft.
            fs::write(&source, "different source at the same path").unwrap();
            ui.refresh(Arc::new(crate::catalog::Listing {
                files: vec![source.clone()],
                ..Default::default()
            }));
            ui.choose_shader(source.clone());
        }
        ui.brightness = BrightnessDraft(rune::TextEdit::new("75"));
        ui.apply_draft(None);
        assert!(monitor_ui_step(&mut c, &mut ui, &inbox).starts_with("Confirmed monitor"));
        assert!(matches!(
            c.saved.as_ref().unwrap().profile,
            WallpaperProfile::Independent { .. }
        ));
        if !matches {
            fs::remove_file(&source).unwrap();
            ui.refresh(Arc::new(crate::catalog::Listing::default()));
        }
        assert_eq!(source.exists(), !deleted);
        ui.edit_shared();
        assert_eq!(ui.output, Some(DisplayTarget::All));
        ui.brightness = BrightnessDraft(rune::TextEdit::new("61"));
        ui.apply_draft(None);
        if matches {
            assert!(
                monitor_ui_step(&mut c, &mut ui, &inbox)
                    .contains("Confirmed music on All Displays")
            );
            let saved = c.saved.as_ref().unwrap();
            assert!(saved.is_v3());
            let shader = wire::shader(saved.profile.single().unwrap()).unwrap();
            assert_eq!(shader.brightness, 61);
            assert_eq!(shader.payload(&c.dir).unwrap().as_ref(), b"music");
        } else {
            assert!(ui.confirmed_shader.is_none());
            assert!(
                ui.status.contains("Select a shader in Library"),
                "{}",
                ui.status
            );
            assert!(matches!(inbox.try_recv(), Err(mpsc::TryRecvError::Empty)));
            assert!(matches!(
                c.saved.as_ref().unwrap().profile,
                WallpaperProfile::Independent { .. }
            ));
        }
    }
}

#[test]
fn monitor_audio_transfer_reconciles_active_and_cached_papertoy_and_milkdrop_drafts() {
    use crate::settings::{AudioEdit, BrightnessDraft, Settings};
    for mode in [AudioMode::SystemPlayback, AudioMode::Microphone] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let first = monitor_apply(root, "DP-1", "visual", mode, 100, None);
        if mode.uses_microphone() {
            assert!(c.work(Job(1, first, 0)).is_err());
            c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        } else {
            c.work(Job(1, first, 0)).unwrap();
        }
        let native = ConfirmedProfile {
            selected_output: DisplayTarget::Named("DP-2".into()),
            ..crate::drop::fixture()
        };
        c.work(Job(
            3,
            Action::PerMonitor(Box::new(Action::ApplyDrop(native))),
            0,
        ))
        .unwrap();
        let (jobs, inbox) = mpsc::sync_channel(1);
        let mut ui = Settings {
            worker: Some(jobs),
            generation: 3,
            outputs: vec!["DP-1".into(), "DP-2".into()],
            drop_renderer: c.drop_renderer.clone(),
            supports_wallpaper_audio: true,
            ..Default::default()
        };
        ui.report(c.report(3, String::new(), false));
        ui.edit_monitor("DP-2".into());
        for (edited, owner) in [("DP-1", "DP-2"), ("DP-2", "DP-1")] {
            ui.edit_monitor(owner.into());
            ui.send(Action::MoveAudio(owner.into()));
            let newer_effect = mode == AudioMode::SystemPlayback && owner == "DP-1";
            if newer_effect {
                ui.mark_audio_edit(AudioEdit::Effects);
                ui.recipe = AudioRecipe::HeatShift;
            }
            monitor_ui_step(&mut c, &mut ui, &inbox);
            if mode.uses_microphone() {
                assert_eq!(ui.audio_output.as_deref(), Some(edited));
                let (token, _, _) = ui.microphone_prompt.clone().unwrap();
                ui.send(Action::ConfirmMicrophone(token));
                monitor_ui_step(&mut c, &mut ui, &inbox);
            }
            assert_eq!(ui.audio_output.as_deref(), Some(owner));
            if newer_effect {
                assert_eq!(ui.audio, mode);
                assert_eq!(
                    ui.recipe,
                    AudioRecipe::HeatShift,
                    "the acknowledgement overwrote a newer effect edit"
                );
            }
            for key in [edited, owner] {
                ui.edit_monitor(key.into());
                let expected = if key == owner { mode } else { AudioMode::Off };
                if key == "DP-1" {
                    assert_eq!(ui.audio, expected);
                    let brightness = if key == owner { "61" } else { "74" };
                    ui.brightness = BrightnessDraft(rune::TextEdit::new(brightness));
                    ui.apply_draft(None);
                } else {
                    let mut draft = ui.drop_draft.profile().unwrap();
                    assert_eq!(draft.engine.audio_mode(), expected);
                    // Native engines recreate their child on a visual edit.
                    draft.render.fps_cap = Some(if key == owner { 35 } else { 25 });
                    ui.send(Action::PerMonitor(Box::new(Action::ApplyDrop(draft))));
                }
                monitor_ui_step(&mut c, &mut ui, &inbox);
                if let Some((token, _, _)) = ui.microphone_prompt.clone() {
                    assert!(mode.uses_microphone() && key == "DP-2" && key == owner);
                    ui.send(Action::ConfirmMicrophone(token));
                    monitor_ui_step(&mut c, &mut ui, &inbox);
                }
                assert_eq!(ui.audio_output.as_deref(), Some(owner));
                assert_eq!(
                    ui.monitor_profile(key).unwrap().engine.audio_mode(),
                    expected
                );
            }
        }
    }
}

#[test]
fn monitor_v3_shared_settings_offer_per_monitor_instead_of_a_legacy_connector_apply() {
    use crate::settings::{Settings, view};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.work(Job(
        1,
        monitor_apply(root, "DP-1", "first", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    let (jobs, inbox) = mpsc::sync_channel(1);
    let mut ui = Settings {
        worker: Some(jobs),
        generation: 1,
        outputs: vec!["DP-1".into(), "DP-2".into()],
        ..Default::default()
    };
    ui.report(c.report(1, String::new(), false));
    assert!(ui.per_monitor);
    ui.edit_shared();
    ui.send(audio_apply(root, AudioMode::Off, 100));
    monitor_ui_step(&mut c, &mut ui, &inbox);
    assert!(ui.wallpaper_v3 && !ui.per_monitor);
    assert!(matches!(
        ui.saved_wallpaper,
        Some(WallpaperProfile::Shared(_))
    ));
    let mut rt = rune::Runtime::new(ui, view, (1200., 800.), rune::Env::new(true, 1.));
    rt.frame(0.);
    assert!(
        rt.find("display-choice:DP-2").is_none(),
        "legacy connector button should not be rendered"
    );
    let (x, y) = rt
        .find("display-choice:Per Monitor")
        .expect("the supported policy is rendered");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
    assert!(rt.state.per_monitor);
    rt.state.edit_monitor("DP-2".into());
    rt.state.send(monitor_apply(
        root,
        "DP-2",
        "only that connector",
        AudioMode::Off,
        100,
        None,
    ));
    monitor_ui_step(&mut c, &mut rt.state, &inbox);
    let saved = store::load(&c.dir).unwrap().unwrap();
    assert!(saved.is_v3());
    let WallpaperProfile::Independent { assignments, .. } = saved.profile else {
        panic!()
    };
    assert_eq!(
        assignments.keys().map(String::as_str).collect::<Vec<_>>(),
        ["DP-2"]
    );
}

#[test]
fn monitor_audio_transfer_reaps_before_start_and_retargets_meter() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.work(Job(
        1,
        monitor_apply(root, "DP-1", "one", AudioMode::SystemPlayback, 100, None),
        0,
    ))
    .unwrap();
    c.work(Job(
        2,
        monitor_apply(root, "DP-2", "two", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    let capture_pid = monitor_pid(root, "DP-1");
    let old_meter = c.meter_renderer().unwrap();
    assert_eq!(c.current_audio_owner().unwrap().output().label(), "DP-1");
    c.work(Job(3, Action::MoveAudio("DP-2".into()), 0)).unwrap();
    assert!(!capture_pid.exists());
    assert_eq!(c.current_audio_owner().unwrap().output().label(), "DP-2");
    assert_ne!(c.meter_renderer(), Some(old_meter));
    assert_eq!(
        c.report(3, String::new(), false).audio_output.as_deref(),
        Some("DP-2")
    );
    assert_eq!(
        fs::read_to_string(root.join("capture-owner-pid")).unwrap(),
        monitor_pid(root, "DP-2")
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
    );
}

#[test]
fn monitor_audio_fences_live_owner_even_after_loading_a_peers_record() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    for (id, output, audio) in [
        (1, "DP-1", AudioMode::SystemPlayback),
        (2, "DP-2", AudioMode::Off),
    ] {
        c.work(Job(
            id,
            monitor_apply(root, output, output, audio, 100, None),
            0,
        ))
        .unwrap();
    }
    let old_capture = monitor_pid(root, "DP-1");
    let prior = c.saved.clone().unwrap();
    let mut peer = prior.profile.clone();
    let WallpaperProfile::Independent { assignments, .. } = &mut peer else {
        panic!()
    };
    assignments.get_mut("DP-1").unwrap().engine.disable_audio();
    let store::Engine::PaperToy { audio, .. } = &mut assignments.get_mut("DP-2").unwrap().engine
    else {
        panic!()
    };
    audio.mode = AudioMode::SystemPlayback;
    store::save_wallpaper(&c.dir, Some(&prior), &peer).unwrap();
    c.work(Job(3, Action::LoadDraft, 0)).unwrap();
    let error = c
        .work(Job(
            4,
            monitor_apply(root, "DP-2", "DP-2", AudioMode::SystemPlayback, 100, None),
            0,
        ))
        .unwrap_err();
    assert!(error.contains("still owns audio"), "{error}");
    assert!(old_capture.exists());
    assert_eq!(c.current_audio_owner().unwrap().output().label(), "DP-1");
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, peer);
}

#[test]
fn monitor_apply_does_not_authorize_reconnect_or_fallback_for_a_peer_modified_assignment() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    for (id, key) in [(1, "DP-1"), (2, "DP-2"), (3, "DP-3")] {
        c.work(Job(
            id,
            monitor_apply(root, key, key, AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
    }
    let b = monitor_pid(root, "DP-2");
    let unaffected = monitor_pid(root, "DP-3");
    let prior = c.saved.clone().unwrap();
    let mut peer = prior.profile.clone();
    let WallpaperProfile::Independent { assignments, .. } = &mut peer else {
        panic!()
    };
    let assignment = assignments.get_mut("DP-2").unwrap();
    assignment.engine = with_source(&assignment.launch("DP-2"), "unplayed peer B").engine;
    store::save_wallpaper(&c.dir, Some(&prior), &peer).unwrap();
    c.work(Job(4, Action::LoadDraft, 0)).unwrap();
    c.work(Job(
        5,
        monitor_apply(root, "DP-1", "edited A", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    assert_eq!(monitor_pid(root, "DP-2"), b);
    let saved = c.saved.clone().unwrap();

    c.topology.publish(["DP-1".into()]);
    assert!(
        c.watch_independent()
            .unwrap()
            .contains("stopped on DP-2, DP-3")
    );
    assert!(!b.exists() && !unaffected.exists());
    c.topology
        .publish(["DP-1".into(), "DP-2".into(), "DP-3".into()]);
    assert_eq!(
        c.watch_independent().as_deref(),
        Some("Restored wallpaper on DP-3.")
    );
    assert_eq!(monitor_pid(root, "DP-2"), b);
    assert_ne!(monitor_pid(root, "DP-3"), unaffected);

    // A failed attempt to change policies must not bypass the same fence.
    fs::write(root.join("fail-start-_shared"), "").unwrap();
    assert!(
        c.work(Job(6, audio_apply(root, AudioMode::Off, 50), 0))
            .is_err()
    );
    assert_eq!(monitor_pid(root, "DP-2"), b);
    assert_eq!(
        c.active
            .named()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>(),
        ["DP-1", "DP-3"]
    );
    assert_eq!(store::load(&c.dir).unwrap(), Some(saved));

    c.work(Job(7, Action::Resume, 0)).unwrap();
    assert_ne!(monitor_pid(root, "DP-2"), b);
    assert_eq!(fs::read(root.join("source")).unwrap(), b"unplayed peer B");
}

#[test]
fn monitor_fresh_resume_restores_late_non_microphone_connector_without_saving() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let profile_dir = root.join("config");
    private_dir(&profile_dir).unwrap();
    let assignments = [
        ("DP-1", "saved A", AudioMode::Off),
        ("DP-2", "saved B", AudioMode::Off),
        ("DP-3", "saved microphone", AudioMode::Microphone),
    ]
    .into_iter()
    .map(|(key, source, mode)| {
        (
            key.into(),
            store::Assignment {
                engine: store::Engine::PaperToy {
                    content: store::PaperToyContent::Glsl {
                        shader_path: root.join(format!("{key}.glsl")).to_str().unwrap().into(),
                        shader_source: source.into(),
                    },
                    brightness: 100,
                    audio: store::AudioSettings {
                        mode,
                        ..Default::default()
                    },
                },
                render: Default::default(),
            },
        )
    })
    .collect();
    let wallpaper = WallpaperProfile::Independent {
        assignments,
        overrides: Default::default(),
    };
    store::save_wallpaper(&profile_dir, None, &wallpaper).unwrap();
    let disk = profile_dir.join(store::PROFILE_FILENAME);
    let bytes = fs::read(&disk).unwrap();
    let inode = fs::metadata(&disk).unwrap().ino();

    let mut c = multi_fixture(root);
    c.topology.publish(["DP-1".into()]);
    assert!(
        c.work(Job(1, Action::Resume, 0))
            .unwrap()
            .contains("1 running")
    );
    let a = monitor_pid(root, "DP-1");
    assert!(a.exists() && !root.join("pid-DP-2").exists());

    // The outputs can appear before the worker has polled the disconnected state.
    c.topology
        .publish(["DP-1".into(), "DP-2".into(), "DP-3".into()]);
    assert_eq!(
        c.watch_independent().as_deref(),
        Some("Restored wallpaper on DP-2.")
    );
    assert!(monitor_pid(root, "DP-2").exists());
    assert_eq!(fs::read(root.join("source")).unwrap(), b"saved B");
    assert_eq!(monitor_pid(root, "DP-1"), a);
    assert!(!root.join("pid-DP-3").exists());
    assert_eq!(fs::read(&disk).unwrap(), bytes);
    assert_eq!(fs::metadata(&disk).unwrap().ino(), inode);
}

#[test]
fn monitor_pause_resume_quiet_reconnect_and_quit_preserve_confirmed_record() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    for (id, target) in [(1, "DP-1"), (2, "DP-2")] {
        c.work(Job(
            id,
            monitor_apply(root, target, target, AudioMode::Off, 100, None),
            0,
        ))
        .unwrap();
    }
    let disk = c.dir.join(store::PROFILE_FILENAME);
    let bytes = fs::read(&disk).unwrap();
    let a = monitor_pid(root, "DP-1");
    let b = monitor_pid(root, "DP-2");
    c.topology.publish(["DP-2".into()]);
    c.watch_independent();
    assert!(!a.exists() && b.exists());
    c.topology.publish(["DP-1".into(), "DP-2".into()]);
    c.watch_independent();
    assert_ne!(monitor_pid(root, "DP-1"), a);
    assert_eq!(monitor_pid(root, "DP-2"), b);
    let a = monitor_pid(root, "DP-1");
    c.work(Job(3, Action::Pause, 0)).unwrap();
    assert!(!a.exists() && !b.exists());
    c.work(Job(4, Action::Resume, 0)).unwrap();
    let a = monitor_pid(root, "DP-1");
    let b = monitor_pid(root, "DP-2");
    c.work(Job(5, Action::SetQuiet(true), 0)).unwrap();
    assert!(!a.exists() && !b.exists());
    c.work(Job(6, Action::ResumeFromQuiet, c.quiet.epoch))
        .unwrap();
    let a = monitor_pid(root, "DP-1");
    let b = monitor_pid(root, "DP-2");
    assert!(a.exists() && b.exists());
    let (jobs, inbox) = mpsc::channel();
    drop(jobs);
    c.run(inbox, |_| ());
    assert!(!a.exists() && !b.exists());
    assert_eq!(fs::read(disk).unwrap(), bytes);
}

#[test]
fn monitor_mix_keeps_running_glsl_when_optional_native_engines_are_missing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.work(Job(
        1,
        monitor_apply(root, "DP-1", "one", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    let glsl = monitor_pid(root, "DP-1");
    let mut pipes = crate::pipes::fixture();
    pipes.selected_output = DisplayTarget::Named("DP-2".into());
    let mut drop = crate::drop::fixture();
    drop.selected_output = DisplayTarget::Named("DP-3".into());
    for (id, action, error) in [
        (2, Action::ApplyPipes(pipes.clone()), crate::pipes::MISSING),
        (3, Action::ApplyDrop(drop.clone()), crate::drop::MISSING),
    ] {
        assert!(
            c.work(Job(id, Action::PerMonitor(Box::new(action)), 0))
                .unwrap_err()
                .contains(error)
        );
        assert!(glsl.exists());
    }
    c.pipes_renderer = Some(crate::pipes::mock_binary(root));
    c.drop_renderer = Some(crate::drop::mock_binary(root));
    c.work(Job(
        4,
        Action::PerMonitor(Box::new(Action::ApplyPipes(pipes))),
        0,
    ))
    .unwrap();
    c.work(Job(
        5,
        Action::PerMonitor(Box::new(Action::ApplyDrop(drop))),
        0,
    ))
    .unwrap();
    let native = pipes_pid(root);
    let milkdrop = drop_pid(root);
    assert!(glsl.exists() && native.exists() && milkdrop.exists());
    assert_eq!(c.report(5, String::new(), false).running_outputs.len(), 3);
    c.work(Job(6, Action::Pause, 0)).unwrap();
    assert!(!glsl.exists() && !native.exists() && !milkdrop.exists());
}

#[test]
fn monitor_save_stop_reaps_prepared_and_untouched_slots_and_never_resumes_mic() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.work(Job(
        1,
        monitor_apply(root, "DP-1", "one", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    assert!(
        c.work(Job(
            2,
            monitor_apply(root, "DP-2", "two", AudioMode::Microphone, 100, None),
            0
        ))
        .is_err()
    );
    c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
    let mic = monitor_pid(root, "DP-2");
    let mut interrupted = false;
    let error = c
        .work_reporting(
            Job(
                4,
                monitor_apply(root, "DP-1", "new", AudioMode::Off, 100, Some(31)),
                0,
            ),
            &mut |r| {
                if r.text.ends_with("Saving wallpaper…")
                    || r.text == "Microphone capture requested. Saving wallpaper…"
                {
                    interrupted = r.save_stop.unwrap().request(false);
                }
            },
        )
        .unwrap_err();
    assert!(interrupted && error.contains("Save interrupted"), "{error}");
    assert!(!c.active.is_running() && !mic.exists() && !monitor_pid(root, "DP-1").exists());
    let saved = fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap();
    c.topology.publish(["DP-1".into()]);
    c.watch_independent();
    c.topology.publish(["DP-1".into(), "DP-2".into()]);
    c.watch_independent();
    assert!(!c.active.is_running());
    assert!(
        c.work(Job(5, Action::Resume, 0))
            .unwrap_err()
            .contains("confirm microphone")
    );
    assert!(c.microphone_prompt.is_some() && !c.active.is_running());
    assert_eq!(
        fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap(),
        saved
    );
}

#[test]
fn live_meter_retries_unavailable_but_stays_off_during_apply_and_pause() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("meter"), "").unwrap();
    fs::write(root.join("meter-unavailable"), "").unwrap();
    let mut controller = quiet_fixture(root);
    controller
        .work(Job(1, audio_apply(root, AudioMode::SystemPlayback, 100), 0))
        .unwrap();
    let renderer = controller.meter_renderer().unwrap();
    let demand = controller.meter_demand();
    let (jobs, rx) = mpsc::channel();
    let (emit, reports) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        controller.run(rx, |r| {
            let _ = emit.send(r);
        })
    });
    let wait = |condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let operations = || fs::read_to_string(root.join("meter-operations")).unwrap_or_default();
    let codes = || {
        operations()
            .lines()
            .map(|line| line.as_bytes()[0])
            .collect::<Vec<_>>()
    };
    let bass = || {
        demand.bars()[0]
            .with_rgba(|_, _, rgba| rgba[..4].to_vec())
            .unwrap()
    };
    std::thread::sleep(Duration::from_millis(230));
    assert!(operations().is_empty());
    demand.set(Some(renderer));
    let ticket = demand.ticket(renderer).unwrap();
    wait(&|| codes().starts_with(b"678"));
    assert_eq!(bass(), [76, 85, 101, 255]);
    fs::remove_file(root.join("meter-unavailable")).unwrap();
    wait(&|| bass() == [59, 196, 163, 255]);

    let apply = audio_apply(root, AudioMode::SystemPlayback, 100);
    fs::write(root.join("music.glsl"), "music changed").unwrap();
    fs::write(root.join("hold-swapped"), "").unwrap();
    jobs.send(Job(2, apply, 0)).unwrap();
    wait(&|| root.join("at-swapped").exists());
    let at_trial = codes();
    assert!(at_trial.ends_with(b"81"), "{at_trial:?}");
    std::thread::sleep(METER_INTERVAL + METER_REVOCATION_POLL);
    assert_eq!(codes(), at_trial);
    // Wait for a new frame from the resumed meter, not just a request logged
    // by the peer while the controller might still be reading its response.
    assert!(demand.publish(ticket, [0; 4]));
    fs::remove_file(root.join("hold-swapped")).unwrap();
    wait(&|| codes()[at_trial.len()..].starts_with(b"267"));
    let applied = reports.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(applied.confirmed_apply, Some(2));
    wait(&|| bass() == [59, 196, 163, 255]);

    fs::write(root.join("meter-no-disable-ack"), "").unwrap();
    jobs.send(Job(3, Action::Pause, 0)).unwrap();
    let paused = reports
        .recv_timeout(Duration::from_millis(90))
        .expect("healthy Pause waited for a Disable ACK");
    assert_eq!(
        (paused.id, paused.playback, paused.meter_renderer),
        (3, Playback::Paused, None)
    );
    assert!(codes().ends_with(b"78"));
    assert!(!demand.publish(ticket, [255; 4]));
    assert_eq!(bass(), [76, 85, 101, 255]);
    let after_pause = codes();
    std::thread::sleep(METER_INTERVAL + METER_REVOCATION_POLL);
    assert_eq!(codes(), after_pause);
    drop(jobs);
    worker.join().unwrap();
}

#[test]
fn healthy_quiet_sends_disable_without_waiting_for_ack() {
    for external in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for marker in ["meter", "meter-no-disable-ack"] {
            fs::write(root.join(marker), "").unwrap();
        }
        let mut controller = quiet_fixture(root);
        controller
            .work(Job(1, audio_apply(root, AudioMode::SystemPlayback, 100), 0))
            .unwrap();
        let renderer = controller.meter_renderer().unwrap();
        let demand = controller.meter_demand();
        let dir = controller.dir.clone();
        let (jobs, rx) = mpsc::sync_channel(2);
        let (emit, reports) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            controller.run(rx, |r| {
                let _ = emit.send(r);
            })
        });
        demand.set(Some(renderer));
        let deadline = Instant::now() + Duration::from_secs(2);
        while demand.bars()[0]
            .with_rgba(|_, _, rgba| rgba[..4] == [76, 85, 101, 255])
            .unwrap()
        {
            assert!(
                Instant::now() < deadline,
                "never received the initial meter sample"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        if external {
            crate::quiet::set_enabled(&dir, true).unwrap();
        } else {
            jobs.send(Job(2, Action::SetQuiet(true), 0)).unwrap();
        }
        // External Quiet is observed by the idle watcher, not the action inbox.
        let budget = if external {
            QUIET_POLL + Duration::from_millis(90)
        } else {
            Duration::from_millis(90)
        };
        let r = reports
            .recv_timeout(budget)
            .expect("healthy Quiet waited for a Disable ACK");
        assert_eq!(
            (r.quiet, r.playback, r.meter_renderer, r.quiet_event),
            (Quiet::On, Playback::Paused, None, external)
        );
        let operations = fs::read_to_string(root.join("meter-operations")).unwrap();
        assert!(
            operations
                .lines()
                .map(|line| line.as_bytes()[0])
                .collect::<Vec<_>>()
                .ends_with(b"78")
        );
        drop(jobs);
        worker.join().unwrap();
    }
}

enum HeldMeterStop {
    Pause,
    Quiet,
    ExternalQuiet,
    Quit,
}

fn stop_held_meter_sample(stop_by: HeldMeterStop) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for marker in ["meter", "hold-meter-sample"] {
        fs::write(root.join(marker), "").unwrap();
    }
    let mut controller = quiet_fixture(root);
    controller
        .work(Job(1, audio_apply(root, AudioMode::SystemPlayback, 100), 0))
        .unwrap();
    let renderer = controller.meter_renderer().unwrap();
    let pid = Path::new("/proc").join(fs::read_to_string(root.join("pid")).unwrap());
    let demand = controller.meter_demand();
    let stop = controller.stop.clone();
    let dir = controller.dir.clone();
    let (jobs, rx) = mpsc::sync_channel(2);
    let (emit, reports) = mpsc::channel();
    let (done, joined) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        controller.run(rx, |r| {
            let _ = emit.send(r);
        });
        done.send(()).unwrap();
    });
    demand.set(Some(renderer));
    let ticket = demand.ticket(renderer).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !root.join("at-meter-sample").exists() {
        assert!(Instant::now() < deadline, "did not reach the held sample");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(pid.exists());
    let prompt = Duration::from_millis(90); // Less than the 100 ms meter deadline.
    match stop_by {
        HeldMeterStop::Pause => jobs.send(Job(2, Action::Pause, 0)).unwrap(),
        HeldMeterStop::Quiet => jobs.send(Job(2, Action::SetQuiet(true), 0)).unwrap(),
        HeldMeterStop::ExternalQuiet => crate::quiet::set_enabled(&dir, true).unwrap(),
        HeldMeterStop::Quit => stop.store(true, Ordering::Release),
    }
    if matches!(stop_by, HeldMeterStop::Quit) {
        joined
            .recv_timeout(prompt)
            .expect("Quit waited for the held meter");
    } else {
        let r = reports
            .recv_timeout(prompt)
            .expect("playback stop waited for the held meter");
        assert_eq!(
            (r.playback, r.meter_renderer, r.retry),
            (Playback::Paused, None, false)
        );
        match stop_by {
            HeldMeterStop::Pause => assert!(r.id == 2 && r.text.starts_with("Paused.")),
            HeldMeterStop::Quiet => assert!(r.id == 2 && r.quiet == Quiet::On),
            HeldMeterStop::ExternalQuiet => assert!(r.quiet_event && r.quiet == Quiet::On),
            HeldMeterStop::Quit => unreachable!(),
        }
    }
    assert!(!pid.exists(), "stopped renderer was not reaped");
    // Release only after the action is done: this peer never finished its
    // original exchange, nor was a new Disable round trip started against it.
    fs::remove_file(root.join("hold-meter-sample")).unwrap();
    let operations = fs::read_to_string(root.join("meter-operations")).unwrap();
    assert_eq!(
        operations
            .lines()
            .map(|line| line.as_bytes()[0])
            .collect::<Vec<_>>(),
        b"67"
    );
    assert!(!demand.publish(ticket, [255; 4]));
    assert_eq!(
        demand.bars()[0]
            .with_rgba(|_, _, rgba| rgba[..4].to_vec())
            .unwrap(),
        [76, 85, 101, 255]
    );
    drop(jobs);
    worker.join().unwrap();
}

#[test]
fn pause_preempts_a_held_live_meter_sample() {
    stop_held_meter_sample(HeldMeterStop::Pause);
}

#[test]
fn queued_quiet_preempts_a_held_live_meter_sample() {
    stop_held_meter_sample(HeldMeterStop::Quiet);
}

#[test]
fn external_quiet_epoch_preempts_a_held_live_meter_sample() {
    stop_held_meter_sample(HeldMeterStop::ExternalQuiet);
}

#[test]
fn quit_preempts_a_held_live_meter_sample() {
    stop_held_meter_sample(HeldMeterStop::Quit);
}

#[test]
fn late_meter_terminal_exit_preserves_waiting_for_display_and_retry_for_pt1_and_pt2() {
    for version in [1, 2] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for marker in ["meter", "meter-output-lost"] {
            fs::write(root.join(marker), "").unwrap();
        }
        let mut controller = quiet_fixture(root);
        let mut action = if version == 1 {
            audio_apply(root, AudioMode::SystemPlayback, 100)
        } else {
            bundle_apply(root, AudioMode::SystemPlayback)
        };
        let Action::Apply(_, target, ..) = &mut action else {
            unreachable!()
        };
        *target = DisplayTarget::Named("DP-2".into());
        controller.work(Job(1, action, 0)).unwrap();
        assert_eq!(paper(&controller).version, version);
        let renderer = controller.meter_renderer().unwrap();
        let demand = controller.meter_demand();
        let (jobs, rx) = mpsc::sync_channel(2);
        let (emit, reports) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            controller.run(rx, |r| {
                let _ = emit.send(r);
            })
        });
        demand.set(Some(renderer));
        let lost = reports.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            lost.text,
            "Waiting for display: DP-2. Reconnect it, then Retry."
        );
        assert!(lost.retry && lost.meter_renderer.is_none());
        assert!(demand.ticket(renderer).is_none());
        fs::remove_file(root.join("meter-output-lost")).unwrap();
        jobs.send(Job(2, Action::Retry, 0)).unwrap();
        let resumed = reports.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(resumed.playback, Playback::Running, "{}", resumed.text);
        assert!(!resumed.retry && resumed.meter_renderer.is_some_and(|id| id != renderer));
        drop(jobs);
        worker.join().unwrap();
    }
}

#[test]
fn manual_screensaver_replaces_reaps_and_stops_without_touching_wallpaper() {
    use crate::render_preferences::{Mode, Policy, Store};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    let dir = c.dir.clone();
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    c.wallpaper_feed = Some(wire::WallpaperFeed::new(root.join("sitka-feed")));
    let wallpaper = Path::new("/proc").join(fs::read_to_string(root.join("pid")).unwrap());
    let saved = store::load(&dir).unwrap().unwrap();
    c.set_screensaver_enabled(false).unwrap(); // The switch is for idle launches only.
    Store::load(&dir)
        .save_screensaver(Mode {
            policy: Policy::Override,
            defaults: RenderPreferences {
                render_scale_percent: Some(75),
                fps_cap: Some(24),
                ..Default::default()
            },
        })
        .unwrap();

    let stop = c.stop.clone();
    let (jobs, rx) = mpsc::channel();
    let (report, reports) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        c.run(rx, |r| {
            let _ = report.send(r);
        })
    });
    let next = || {
        reports
            .recv_timeout(Duration::from_secs(5))
            .expect("controller report")
    };
    let read_pid = |old: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(pid) = fs::read_to_string(root.join("manual-pid"))
                && pid != old
            {
                return pid;
            }
            assert!(Instant::now() < deadline, "manual renderer did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let manual = |epoch| {
        Job(
            2,
            Action::StartScreensaverNow(vec!["DP-2".into(), "DP-1".into()]),
            epoch,
        )
    };
    let start = |epoch, old: &str| {
        jobs.send(manual(epoch)).unwrap();
        let r = next();
        assert!(
            r.manual_screensaver && r.text.starts_with("Screensaver started"),
            "{}",
            r.text
        );
        read_pid(old)
    };
    let alive = |pid: &str| Path::new("/proc").join(pid).exists();
    let first = start(0, "");
    assert_eq!(
        fs::read(root.join("manual-source")).unwrap(),
        include_bytes!("../../examples/Tidelines.glsl")
    );
    let argv = fs::read_to_string(root.join("manual-argv")).unwrap();
    assert!(!argv.lines().any(|arg| arg == "--feed-dir"));
    assert!(argv.ends_with("--screensaver\n--dismiss-on-input\n--no-audio\n--render-scale\n0.75\n--frame-rate\n24\n--output\nid=DP-1,layer=overlay\n--output\nid=DP-2,layer=overlay"), "{argv}");

    let bundle = crate::bundle::fixture();
    fs::write(dir.join(SCREENSAVER_FILENAME), &bundle).unwrap();
    let second = start(0, &first);
    assert!(!alive(&first) && wallpaper.exists());
    assert_eq!(fs::read(root.join("manual-source")).unwrap(), bundle);
    assert!(
        fs::read_to_string(root.join("manual-argv"))
            .unwrap()
            .ends_with("\n--bundle")
    );
    fs::write(root.join("dismiss-manual"), "").unwrap();
    let r = next();
    assert!(r.manual_screensaver && r.text.is_empty());
    assert!(!alive(&second) && wallpaper.exists());
    fs::remove_file(root.join("dismiss-manual")).unwrap();
    assert_eq!(store::load(&dir).unwrap().unwrap(), saved);

    let third = start(0, &second);
    jobs.send(Job(3, Action::SetQuiet(true), 0)).unwrap();
    let r = next();
    assert!(r.quiet == Quiet::On && r.playback == Playback::Paused);
    assert!(!alive(&third) && !wallpaper.exists()); // Existing Quiet behavior also stops wallpaper.
    jobs.send(manual(r.quiet_epoch)).unwrap();
    let r = next();
    assert!(r.manual_screensaver && r.text == screensaver::MANUAL_QUIET_NOTICE);
    assert_eq!(fs::read_to_string(root.join("manual-pid")).unwrap(), third);

    jobs.send(Job(4, Action::SetQuiet(false), 1)).unwrap();
    let r = next();
    assert_eq!(r.quiet_epoch, 2);
    let fourth = start(r.quiet_epoch, &third);
    stop.store(true, Ordering::Release);
    drop(jobs);
    worker.join().unwrap();
    assert!(!alive(&fourth));
}

#[test]
fn late_stop_after_writer_settles_uses_the_normal_inbox() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = quiet_fixture(tmp.path());
    let (worker, jobs) = mpsc::sync_channel(1);
    let mut s = crate::settings::Settings {
        worker: Some(worker),
        ..Default::default()
    };
    s.send(audio_apply(tmp.path(), AudioMode::Microphone, 100));
    let prompt = c.work(jobs.try_recv().unwrap()).unwrap_err();
    s.report(c.report(1, prompt, false));
    s.send(Action::ConfirmMicrophone(1));
    let mut ready = None;
    let text = c
        .work_reporting(jobs.try_recv().unwrap(), &mut |r| ready = Some(r))
        .unwrap();
    // Simulate a slow UI: READY is visible but the final reply is still queued.
    s.report(ready.unwrap());
    s.send(Action::Pause);
    s.report(c.report(2, text, false));
    let pause = jobs.try_recv().unwrap();
    assert!(matches!(pause, Job(3, Action::Pause, 0)));
    let text = c.work(pause).unwrap();
    s.report(c.report(3, text, false));
    assert!(s.playback == Playback::Paused && s.live_microphone().is_none());
    assert!(c.active.shared().is_none());
}

#[test]
fn settings_and_tray_can_stop_microphone_while_profile_writer_is_blocked() {
    check_stalled_save(false);
}

#[test]
fn settings_and_tray_stop_active_recorder_before_bundle_fsync_returns() {
    check_stalled_save(true);
}

fn check_stalled_save(installing_bundle: bool) {
    use crate::settings::{Settings, view};
    use rune::{Env, Key, KeyEvent, Runtime, TrayItem};
    for (tray, quiet) in [(false, false), (false, true), (true, false), (true, true)] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("mock-recorder"), "").unwrap();
        let c = quiet_fixture(root);
        let dir = c.dir.clone();
        private_dir(&dir).unwrap();
        let (jobs, rx) = mpsc::sync_channel(1);
        let (reports, responses) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            c.run(rx, |r| {
                let _ = reports.send(r);
            })
        });
        let mut s = Settings {
            worker: Some(jobs),
            ..Default::default()
        };
        if quiet && !tray {
            s.page = crate::settings::Page::AppSettings;
        }
        let timeout = Duration::from_secs(5);
        let receive = || responses.recv_timeout(timeout).expect("controller report");
        s.send(audio_apply(root, AudioMode::Microphone, 100));
        s.report(receive());
        let (token, _, identity) = s.microphone_prompt.as_ref().unwrap();
        assert!(identity.contains(root.join("music.glsl").to_str().unwrap()));
        let token = *token;
        let mut original = None;
        let mut writer_dir = dir.clone();
        if installing_bundle {
            s.send(Action::ConfirmMicrophone(token));
            s.report(receive()); // profile writer progress
            s.report(receive()); // confirmed PT1 microphone wallpaper
            assert_eq!(s.live_microphone(), Some(AudioMode::Microphone));
            original = store::load(&dir).unwrap();
            assert!(original.is_some());
            writer_dir.push("bundles");
        }
        let (entered, held) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let _hook = store::test_hooks::before_next_replace(&writer_dir, move || {
            entered.send(()).map_err(io::Error::other)?;
            blocked
                .recv_timeout(Duration::from_secs(15))
                .map_err(io::Error::other)
        });
        if installing_bundle {
            s.send(bundle_apply(root, AudioMode::Off));
        } else {
            s.send(Action::ConfirmMicrophone(token));
        }
        held.recv_timeout(timeout).unwrap();
        s.report(receive());
        assert_eq!(s.live_microphone(), Some(AudioMode::Microphone));
        assert!(
            s.playback_switch_disabled(),
            "ordinary jobs must stay serialized"
        );
        assert!(s.tray_menu().contains(&TrayItem::action(
            "pause",
            "Stop microphone & pause wallpaper"
        )));
        assert!(
            s.tray_menu()
                .contains(&TrayItem::action("quiet", Quiet::Off.toggle_label()))
        );
        let processes = ["pid", "recorder-pid"]
            .map(|file| Path::new("/proc").join(fs::read_to_string(root.join(file)).unwrap()));
        assert!(processes.iter().all(|p| p.exists()));
        let mut rt = Runtime::new(s, view, (1100., 950.), Env::new(true, 1.));
        rt.frame(0.);
        assert!(rt.accessibility_tree().nodes.iter().any(|(_, n)| {
            n.label().is_some_and(|label| {
                label.contains("Microphone capture requested. Stop microphone")
            })
        }));
        if tray {
            if quiet {
                rt.state.toggle_quiet()
            } else {
                crate::tray::pause(&mut rt.state)
            }
        } else {
            let key = if quiet { "quiet-mode" } else { "playback" };
            for _ in 0..80 {
                if rt.presented_focus_key() == Some(key) {
                    break;
                }
                rt.key(KeyEvent {
                    key: Key::Tab,
                    mods: Default::default(),
                });
                rt.frame(0.);
            }
            assert_eq!(rt.presented_focus_key(), Some(key));
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: Default::default(),
            });
            rt.frame(0.);
        }
        rt.state.report(
            responses
                .recv_timeout(Duration::from_secs(2))
                .expect("stop while writer held"),
        );
        assert!(processes.iter().all(|p| !p.exists()));
        assert!(rt.state.playback == Playback::Paused && rt.state.live_microphone().is_none());
        if quiet {
            rt.state.report(receive());
            assert_eq!(rt.state.quiet, Quiet::On);
            assert!(crate::quiet::enabled(&dir).unwrap());
        }
        if installing_bundle {
            assert_eq!(store::load(&dir).unwrap(), original);
            assert!(
                recovery::read(&File::open(&dir).unwrap())
                    .unwrap()
                    .is_none()
            );
        } else {
            assert!(matches!(store::load(&dir), Err(StoreError::Busy)));
        }
        release.send(()).unwrap();
        let settled = receive();
        assert!(settled.running_audio.is_none() && settled.confirmed_apply.is_none());
        rt.state.report(settled);
        assert!(rt.state.save_stop.is_none());
        if installing_bundle {
            assert_eq!(store::load(&dir).unwrap(), original);
            assert!(processes.iter().all(|p| !p.exists()));
            assert!(
                recovery::read(&File::open(&dir).unwrap())
                    .unwrap()
                    .is_none()
            );
        }
        drop(rt);
        worker.join().unwrap();
    }
}

fn bundle_apply(root: &Path, mode: AudioMode) -> Action {
    let file = root.join("Audio.ptbundle");
    let (mut m, _) = crate::bundle::decode(&crate::bundle::fixture()).unwrap();
    m.image.channels.push(crate::bundle::Channel {
        slot: 0,
        source: "audio".into(),
        filter: "linear".into(),
        wrap: None,
        vflip: false,
    });
    let bytes = m.encode(&[]).unwrap();
    fs::write(&file, &bytes).unwrap();
    Action::Apply(
        ShaderSource::Imported(file, blake3::hash(&bytes)),
        DisplayTarget::All,
        Default::default(),
        mode,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        100,
    )
}

#[test]
fn bundle_microphone_permission_is_not_reused_on_restore_retry_or_protocol_fallback() {
    for mode in [AudioMode::Microphone, AudioMode::SystemAndMicrophone] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = quiet_fixture(root);
        assert!(
            c.work(Job(1, bundle_apply(root, mode), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        assert!(c.active.shared().is_none());
        fs::remove_file(root.join("Audio.ptbundle")).unwrap();
        c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        assert_eq!(paper(&c).version, 2);
        assert_eq!(paper(&c).audio, mode);
        drop(c);
        let mut c = quiet_fixture(root);
        for (id, action) in [(3, Action::Restore), (5, Action::Retry)] {
            assert!(
                c.work(Job(id, action, 0))
                    .unwrap_err()
                    .contains("confirm microphone")
            );
            assert!(c.active.shared().is_none());
            c.work(Job(id + 1, Action::ConfirmMicrophone(id), 0))
                .unwrap();
            assert_eq!(paper(&c).audio, mode);
            if id == 3 {
                c.lost("output disconnected");
            }
        }
        fs::write(
            &c.bin,
            include_str!("mock_renderer.py").replace(
                "previous = root",
                "if '--no-audio' in sys.argv: sys.exit(1)\nprevious = root",
            ),
        )
        .unwrap();
        for (id, action, version) in [
            (7, audio_apply(root, AudioMode::Off, 100), 2),
            (11, bundle_apply(root, AudioMode::Off), 1),
        ] {
            if version == 1 {
                assert!(
                    c.work(Job(9, audio_apply(root, mode, 100), 0))
                        .unwrap_err()
                        .contains("confirm microphone")
                );
                c.work(Job(10, Action::ConfirmMicrophone(9), 0)).unwrap();
            }
            assert_eq!(paper(&c).version, version);
            fs::remove_file(root.join("pid")).unwrap();
            let err = c.work(Job(id, action, 0)).unwrap_err();
            assert!(err.contains("confirm microphone"), "{err}");
            assert!(c.active.shared().is_none() && !root.join("pid").exists());
            assert_eq!(c.microphone_prompt.as_ref().unwrap().0, id);
            c.work(Job(id + 1, Action::ConfirmMicrophone(id), 0))
                .unwrap();
            assert_eq!(paper(&c).version, version);
            assert_eq!(paper(&c).audio, mode);
        }
    }
}

#[test]
fn microphone_is_one_start_only_even_across_resume_quiet_exit_and_login() {
    for (mode, flag) in [
        (AudioMode::Microphone, "source"),
        (AudioMode::SystemAndMicrophone, "both"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = quiet_fixture(root);
        c.work(Job(1, Action::LoadDraft, 0)).unwrap();
        assert!(
            c.work(Job(2, audio_apply(root, mode, 100), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        assert!(!root.join("pid").exists());
        assert_eq!(
            c.report(2, String::new(), false)
                .microphone_prompt
                .unwrap()
                .1,
            mode
        );
        c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
        let r = c.report(3, String::new(), false);
        assert_eq!(r.running_audio, Some(mode));
        assert_eq!(r.confirmed_apply, Some(2));
        assert!(r.microphone_prompt.is_none());
        assert_eq!(
            fs::read_to_string(root.join("argv")).unwrap(),
            format!("--all-displays\n--audio-reactive\n--audio-capture\n{flag}")
        );
        assert!(
            fs::read_to_string(c.dir.join(store::PROFILE_FILENAME))
                .unwrap()
                .contains("version = 2")
        );
        assert_eq!(
            store::load(&c.dir)
                .unwrap()
                .unwrap()
                .profile
                .glsl()
                .unwrap()
                .audio,
            mode
        );
        c.work(Job(4, Action::Pause, 0)).unwrap();
        assert!(c.work(Job(5, Action::ConfirmMicrophone(2), 0)).is_err());
        assert!(c.work(Job(6, Action::Resume, 0)).is_err());
        assert!(c.active.shared().is_none());
        c.work(Job(7, Action::ConfirmMicrophone(6), 0)).unwrap();
        let pid = fs::read_to_string(root.join("pid")).unwrap();
        c.work(Job(8, Action::SetQuiet(true), 0)).unwrap();
        assert!(c.active.shared().is_none() && !Path::new("/proc").join(pid).exists());
        c.work(Job(9, Action::SetQuiet(false), c.quiet.epoch))
            .unwrap();
        assert!(c.active.shared().is_none());
        let epoch = c.quiet.epoch;
        assert!(c.work(Job(10, Action::Resume, epoch)).is_err());
        assert!(c.active.shared().is_none());
        c.work(Job(11, Action::ConfirmMicrophone(10), epoch))
            .unwrap();
        c.lost("exit");
        assert!(c.work(Job(12, Action::Retry, epoch)).is_err());
        assert!(c.active.shared().is_none());
        drop(c);
        fs::remove_file(root.join("pid")).unwrap();
        for action in [Action::LoadDraft, Action::Restore, Action::LoginRestore] {
            let mut c = quiet_fixture(root);
            let status = c.work(Job(1, action, 0)).unwrap_or_else(|e| e);
            assert!(status.contains("confirm"));
            let r = c.report(1, status, false);
            assert_eq!(r.restored.unwrap().2, mode);
            assert!(r.playback == Playback::Idle && r.running_audio.is_none());
            assert!(!root.join("pid").exists());
        }
    }
}

#[test]
fn microphone_prompt_preserves_running_child_and_cannot_be_reused_for_another_intent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    assert!(
        c.work(Job(2, audio_apply(root, AudioMode::Microphone, 100), 0))
            .is_err()
    );
    c.work(Job(3, Action::CancelMicrophone, 0)).unwrap();
    assert!(c.work(Job(4, Action::ConfirmMicrophone(2), 0)).is_err());
    assert!(
        c.work(Job(5, audio_apply(root, AudioMode::Microphone, 100), 0))
            .is_err()
    );
    assert!(
        c.work(Job(
            6,
            audio_apply(root, AudioMode::SystemAndMicrophone, 100),
            0
        ))
        .is_err()
    );
    assert!(c.work(Job(7, Action::ConfirmMicrophone(5), 0)).is_err());
    assert_eq!(paper(&c).audio, AudioMode::Off);
    assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    assert!(Path::new("/proc").join(pid).exists());
}

#[test]
fn apply_from_pause_keeps_pause_on_failure_or_cancel_and_runs_new_wallpaper_on_success() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    let playback = |c: &mut Controller| c.report(0, String::new(), false).playback;
    let mic = AudioMode::Microphone;
    c.work(Job(1, audio_apply(root, mic, 100), 0)).unwrap_err();
    c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
    c.work(Job(3, Action::Pause, 0)).unwrap();
    let mut invalid = audio_apply(root, AudioMode::Off, 100);
    let Action::Apply(ref mut source, ..) = invalid else {
        unreachable!()
    };
    *source = ShaderSource::Library(root.join("missing.glsl"));
    assert!(
        c.work(Job(4, invalid, 0))
            .unwrap_err()
            .contains("Cannot read")
    );
    assert_eq!(playback(&mut c), Playback::Paused);
    // A valid file whose renderer exits instead of reporting READY also must
    // not end the pause or rewrite the saved microphone wallpaper.
    fs::write(
        &c.bin,
        include_str!("mock_renderer.py").replace("previous = root", "sys.exit(1)\nprevious = root"),
    )
    .unwrap();
    assert!(
        c.work(Job(5, audio_apply(root, AudioMode::Off, 100), 0))
            .is_err()
    );
    assert_eq!(playback(&mut c), Playback::Paused);
    assert_eq!(c.saved.as_ref().unwrap().revision, 1);
    fs::write(&c.bin, include_str!("mock_renderer.py")).unwrap();
    c.work(Job(6, audio_apply(root, mic, 100), 0)).unwrap_err();
    assert_eq!(playback(&mut c), Playback::Paused);
    c.work(Job(7, Action::CancelMicrophone, 0)).unwrap();
    assert_eq!(playback(&mut c), Playback::Paused);
    c.work(Job(8, Action::ConfirmMicrophone(6), 0)).unwrap_err();
    c.work(Job(9, audio_apply(root, AudioMode::SystemPlayback, 100), 0))
        .unwrap();
    assert_eq!(playback(&mut c), Playback::Running);
    assert_eq!(paper(&c).audio, AudioMode::SystemPlayback);
    c.work(Job(10, Action::Pause, 0)).unwrap();
    c.work(Job(11, audio_apply(root, mic, 100), 0)).unwrap_err();
    assert_eq!(playback(&mut c), Playback::Paused);
    c.work(Job(12, Action::ConfirmMicrophone(11), 0)).unwrap();
    assert!(!c.paused);
    assert_eq!(playback(&mut c), Playback::Running);
    assert_eq!(paper(&c).audio, mic);
}

#[test]
fn negotiated_trials_reuse_microphone_and_only_confirm_finalized_settings() {
    for bundle in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = quiet_fixture(root);
        for flag in ["params", "mock-recorder"] {
            fs::write(root.join(flag), "").unwrap();
        }
        let file = root.join(if bundle { "same.ptbundle" } else { "same.glsl" });
        let write = |suffix: &str| {
            let mut source = format!("shader {suffix}").into_bytes();
            if bundle {
                let (mut m, _) = crate::bundle::decode(&crate::bundle::fixture()).unwrap();
                m.image.source.push_str(suffix);
                source = m.encode(&[]).unwrap();
            }
            fs::write(&file, &source).unwrap();
            source
        };
        let apply = |brightness, recipe, bind_audio_channel0| {
            Action::Apply(
                ShaderSource::Library(file.clone()),
                DisplayTarget::All,
                Default::default(),
                AudioMode::Microphone,
                recipe,
                store::AudioControls {
                    visual_reactive: true,
                    visual_style: store::AudioVisualStyle::Heat,
                    visual_strength_percent: 900,
                    bind_audio_channel0,
                    ..Default::default()
                },
                Default::default(),
                Default::default(),
                None,
                brightness,
            )
        };
        let read = |name| fs::read(root.join(name)).unwrap();
        write("first");
        assert!(
            c.work(Job(1, apply(100, AudioRecipe::ShaderOnly, false), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        let ids = || [read("pid"), read("recorder-pid")];
        let first = ids();
        assert!(paper(&c).supports_params);
        let update = |gain| apply(gain, AudioRecipe::HeatShift, false);
        for (id, flag, message) in [
            (3, "invalid-params", "rejected"),
            (4, "param-limit", "resources"),
        ] {
            fs::write(root.join(flag), "").unwrap();
            assert!(
                c.work(Job(id, update(79), 0))
                    .unwrap_err()
                    .contains(message)
            );
            fs::remove_file(root.join(flag)).unwrap();
            assert_eq!(paper(&c).brightness, 100);
            assert_eq!(store::load(&c.dir).unwrap().unwrap().revision, 1);
            assert_eq!(ids(), first);
        }
        c.work(Job(5, update(79), 0)).unwrap();
        assert_eq!(
            read("trial-params"),
            [1, 79, 2, 4, 3, 70, 0, 135, 3, 132, 0, 0]
        );
        assert!(!root.join("apply-source").exists() && root.join("finalized").exists());
        let second = write("second");
        c.work(Job(6, update(42), 0)).unwrap();
        assert_eq!(read("trial-params")[1], 42);
        assert_eq!(read("apply-source"), second);
        fs::remove_file(root.join("trial-params")).unwrap();
        let third = write("third");
        c.work(Job(7, update(42), 0)).unwrap();
        assert_eq!(read("apply-source"), third);
        assert!(!root.join("trial-params").exists());
        fs::remove_file(root.join("finalized")).unwrap();
        c.work(Job(8, update(42), 0)).unwrap();
        assert!(!root.join("finalized").exists());
        assert_eq!(ids(), first);
        assert!(c.microphone_prompt.is_none());
        assert_eq!(paper(&c).recipe, AudioRecipe::HeatShift);
        if !bundle {
            assert!(
                c.work(Job(9, apply(42, AudioRecipe::HeatShift, true), 0))
                    .unwrap_err()
                    .contains("confirm microphone")
            );
            assert_eq!(ids(), first);
        }
    }
}

#[test]
fn negotiated_save_conflict_rolls_back_params_and_content_without_replacement() {
    for combined in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("params"), "").unwrap();
        let mut c = quiet_fixture(root);
        c.work(Job(1, audio_apply(root, AudioMode::SystemPlayback, 100), 0))
            .unwrap();
        let pid = fs::read(root.join("pid")).unwrap();
        let prior = c.saved.clone().unwrap();
        let mut winner = prior.profile.single().unwrap().clone();
        winner.render.fps_cap = Some(30);
        store::save_confirmed(&c.dir, Some(&prior), &winner).unwrap();
        let mut action = audio_apply(root, AudioMode::SystemPlayback, 49);
        let Action::Apply(_, _, _, _, ref mut recipe, ref mut controls, ..) = action else {
            unreachable!()
        };
        *recipe = AudioRecipe::SoftGlow;
        controls.time_reactive = true;
        if combined {
            fs::write(root.join("music.glsl"), "edited").unwrap();
        }
        assert!(
            c.work(Job(2, action, 0))
                .unwrap_err()
                .contains("Previous wallpaper restored")
        );
        assert!(root.join("rolled-back").exists() && !root.join("finalized").exists());
        assert_eq!(root.join("apply-source").exists(), combined);
        let r = paper(&c);
        assert_eq!(
            r.content_id,
            wire::shader(prior.profile.single().unwrap())
                .unwrap()
                .content_id()
        );
        assert_eq!(
            (r.brightness, r.recipe, r.audio_controls),
            (100, AudioRecipe::ShaderOnly, Default::default())
        );
        assert_eq!(fs::read(root.join("pid")).unwrap(), pid);
        assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, winner);
    }
}

#[test]
fn legacy_peer_replaces_for_each_new_parameter() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    let mut previous = Vec::new();
    for id in 1..=4 {
        let mut action = audio_apply(
            root,
            AudioMode::SystemPlayback,
            if id == 1 { 100 } else { 77 },
        );
        let Action::Apply(_, _, _, _, ref mut recipe, ref mut controls, ..) = action else {
            unreachable!()
        };
        if id >= 3 {
            *recipe = AudioRecipe::ShockRing;
        }
        if id == 4 {
            controls.recipe_strength_percent = 42;
        }
        c.work(Job(id, action, 0)).unwrap();
        assert!(!paper(&c).supports_params);
        let pid = fs::read(root.join("pid")).unwrap();
        assert_ne!(previous, pid);
        previous = pid;
    }
}

#[test]
fn live_audio_shader_swap_reuses_the_child_but_microphone_restarts_require_consent() {
    for mode in [
        AudioMode::SystemPlayback,
        AudioMode::Microphone,
        AudioMode::SystemAndMicrophone,
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("mock-recorder"), "").unwrap();
        let mut c = quiet_fixture(root);
        let start = c.work(Job(1, audio_apply(root, mode, 100), 0));
        if mode.uses_microphone() {
            assert!(start.unwrap_err().contains("confirm microphone"));
            c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        } else {
            start.unwrap();
        }
        let pid = || fs::read_to_string(root.join("pid")).unwrap();
        let recorder = || fs::read_to_string(root.join("recorder-pid")).ok();
        let first = pid();
        let capture = recorder();
        assert_eq!(capture.is_some(), mode.uses_microphone());
        let other = root.join("other.glsl");
        fs::write(&other, "other shader").unwrap();
        let mut apply = audio_apply(root, mode, 100);
        let Action::Apply(ref mut source, ..) = apply else {
            unreachable!()
        };
        *source = ShaderSource::Library(other.clone());
        c.work(Job(3, apply, 0)).unwrap();
        assert!(c.microphone_prompt.is_none());
        assert_eq!(pid(), first);
        assert_eq!(recorder(), capture);
        assert!(capture.is_none_or(|pid| Path::new("/proc").join(pid).exists()));
        assert_eq!(
            fs::read(root.join("apply-source")).unwrap(),
            b"other shader"
        );
        assert!(root.join("finalized").exists());
        assert_eq!(
            c.saved
                .as_ref()
                .unwrap()
                .profile
                .glsl()
                .unwrap()
                .shader_path,
            other.to_str().unwrap()
        );
        let other_mic = if mode == AudioMode::Microphone {
            AudioMode::SystemAndMicrophone
        } else {
            AudioMode::Microphone
        };
        if mode.uses_microphone() {
            // Even a restore of the exact currently running profile is not an explicit swap.
            assert!(
                c.work(Job(4, Action::Restore, 0))
                    .unwrap_err()
                    .contains("confirm microphone")
            );
            assert_eq!(pid(), first);
            c.work(Job(5, Action::CancelMicrophone, 0)).unwrap();
        }
        for (id, action, audio, version) in [
            (6, audio_apply(root, other_mic, 100), other_mic, 1),
            (8, audio_apply(root, other_mic, 50), other_mic, 1),
            (10, bundle_apply(root, other_mic), other_mic, 2),
            (12, audio_apply(root, other_mic, 100), other_mic, 1),
        ] {
            let previous = pid();
            assert!(
                c.work(Job(id, action, 0))
                    .unwrap_err()
                    .contains("confirm microphone")
            );
            assert_eq!(pid(), previous, "no restart before confirmation");
            assert_eq!(c.microphone_prompt.as_ref().unwrap().0, id);
            c.work(Job(id + 1, Action::ConfirmMicrophone(id), 0))
                .unwrap();
            assert_ne!(pid(), previous);
            assert_eq!(paper(&c).audio, audio);
            assert_eq!(paper(&c).version, version);
        }
    }
}

#[test]
fn parked_microphone_and_failed_gain_fallback_each_require_a_new_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    fs::write(root.join("absent"), "").unwrap();
    assert!(
        c.work(Job(1, audio_apply(root, AudioMode::Microphone, 100), 0))
            .is_err()
    );
    c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
    assert!(c.waiting.is_some());
    fs::remove_file(root.join("absent")).unwrap();
    fs::remove_file(root.join("pid")).unwrap();
    assert!(c.work(Job(3, Action::Retry, 0)).is_err());
    assert!(!root.join("pid").exists());
    c.work(Job(4, Action::ConfirmMicrophone(3), 0)).unwrap();
    assert!(c.active.shared().is_some());
    // Fail only the replacement. An ungated fallback would spawn the mock again.
    fs::write(
        &c.bin,
        include_str!("mock_renderer.py").replace(
            "previous = root",
            "if '--no-audio' in sys.argv: sys.exit(1)\nprevious = root",
        ),
    )
    .unwrap();
    fs::remove_file(root.join("pid")).unwrap();
    let error = c
        .work(Job(5, audio_apply(root, AudioMode::Off, 50), 0))
        .unwrap_err();
    assert!(error.contains("confirm microphone"), "{error}");
    assert!(c.active.shared().is_none() && !root.join("pid").exists());
    assert!(c.work(Job(6, Action::ConfirmMicrophone(3), 0)).is_err());
}

#[test]
fn glsl_channel0_override_cannot_change_bundle_playback_or_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("Feedback.ptbundle");
    let bytes = crate::bundle::fixture();
    fs::write(&file, &bytes).unwrap();
    let apply = |source, bind_audio_channel0| {
        Action::Apply(
            source,
            DisplayTarget::All,
            Default::default(),
            AudioMode::SystemPlayback,
            AudioRecipe::ShaderOnly,
            store::AudioControls {
                bind_audio_channel0,
                ..Default::default()
            },
            Default::default(),
            Default::default(),
            None,
            100,
        )
    };
    let mut c = quiet_fixture(root);
    c.work(Job(
        1,
        apply(ShaderSource::Imported(file, blake3::hash(&bytes)), true),
        0,
    ))
    .unwrap();
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    for (i, bind) in [false, true].into_iter().enumerate() {
        c.work(Job(i as u64 + 2, apply(ShaderSource::Confirmed, bind), 0))
            .unwrap();
        assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
        let saved = store::load(&c.dir).unwrap().unwrap();
        let store::Engine::PaperToy { audio, .. } = &saved.profile.single().unwrap().engine else {
            panic!("expected confirmed PaperToy bundle");
        };
        assert_eq!(audio.mode, AudioMode::SystemPlayback);
        assert!(!audio.controls.bind_audio_channel0);
    }
}

#[test]
fn bundle_apply_switch_trial_offline_retry_and_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("Storm - abc123.ptbundle");
    let bytes = crate::bundle::fixture();
    fs::write(&file, &bytes).unwrap();
    let digest = blake3::hash(&bytes);
    let apply = |source| {
        Action::Apply(
            source,
            DisplayTarget::All,
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            100,
        )
    };
    let library = || apply(ShaderSource::Library(file.clone()));
    let plain = || audio_apply(root, AudioMode::Off, 100);
    let pid = || fs::read_to_string(root.join("pid")).unwrap();
    let mut c = quiet_fixture(root);
    c.work(Job(1, plain(), 0)).unwrap();
    let first = pid();
    assert!(
        c.work(Job(
            2,
            apply(ShaderSource::Imported(file.clone(), blake3::hash(b"other"))),
            0
        ))
        .unwrap_err()
        .contains("changed before Apply")
    );
    assert!(!c.dir.join("bundles").exists());
    c.work(Job(
        3,
        apply(ShaderSource::Imported(file.clone(), digest)),
        0,
    ))
    .unwrap();
    let second = pid();
    assert_ne!(first, second);
    let argv = fs::read_to_string(root.join("argv")).unwrap();
    assert!(argv.ends_with("--bundle") && argv.contains("--no-audio"));
    let snapshot = c.dir.join(format!("bundles/{digest}.ptbundle"));
    assert_eq!(fs::read(&snapshot).unwrap(), bytes);
    let profile = fs::read_to_string(c.dir.join("launcher.toml")).unwrap();
    assert!(
        profile.contains("version = 2")
            && profile.contains(&digest.to_string())
            && profile.contains("kind = \"bundle\""),
        "{profile}"
    );
    // A new graph at the same origin must enter an APPLY trial.
    let (mut changed, _) = crate::bundle::decode(&bytes).unwrap();
    changed.image.source.push(' ');
    let alternate = changed.encode(&[]).unwrap();
    fs::write(&file, &alternate).unwrap();
    fs::write(root.join("limit"), "").unwrap();
    assert!(
        c.work(Job(4, library(), 0))
            .unwrap_err()
            .contains("render scale")
    );
    assert_eq!(pid(), second);
    fs::remove_file(root.join("limit")).unwrap();
    c.work(Job(5, library(), 0)).unwrap();
    assert_eq!(pid(), second);
    assert!(root.join("finalized").exists());
    assert_eq!(fs::read(root.join("apply-source")).unwrap(), alternate);
    fs::write(&file, &bytes).unwrap();
    c.work(Job(6, plain(), 0)).unwrap();
    assert_ne!(pid(), second);
    assert!(
        !fs::read_to_string(root.join("argv"))
            .unwrap()
            .contains("--bundle")
    );
    c.work(Job(7, library(), 0)).unwrap();
    c.work(Job(8, Action::UseAsScreensaver(file.clone()), 0))
        .unwrap();
    assert_eq!(fs::read(c.dir.join(SCREENSAVER_FILENAME)).unwrap(), bytes);
    drop(c);
    fs::remove_file(&file).unwrap();
    let mut c = quiet_fixture(root);
    fs::write(root.join("absent"), "").unwrap();
    assert!(
        c.work(Job(9, Action::Restore, 0))
            .unwrap()
            .contains("Waiting")
    );
    assert_eq!(fs::read(root.join("source")).unwrap(), bytes);
    fs::remove_file(root.join("absent")).unwrap();
    fs::remove_file(root.join("source")).unwrap();
    c.work(Job(10, Action::Retry, 0)).unwrap();
    assert_eq!(fs::read(root.join("source")).unwrap(), bytes);
    c.work(Job(11, apply(ShaderSource::Confirmed), 0)).unwrap();
    c.work(Job(12, Action::Pause, 0)).unwrap();
    let mut bad = bytes.clone();
    bad[0] ^= 1;
    fs::write(&snapshot, bad).unwrap();
    fs::write(&file, &bytes).unwrap();
    assert!(
        c.work(Job(13, Action::Restore, 0))
            .unwrap_err()
            .contains("BLAKE3")
    );
    fs::remove_file(&snapshot).unwrap();
    assert!(
        c.work(Job(14, Action::Retry, 0))
            .unwrap_err()
            .contains("bundle snapshot")
    );
    assert!(c.active.shared().is_none() && c.retry);
    c.work(Job(15, library(), 0)).unwrap();
    assert!(c.active.shared().is_some());
    // An external profile change after startup must roll the PT2 trial
    // back, not overwrite the other writer or restart the renderer.
    let before = pid();
    let prior = c.saved.clone().unwrap();
    let mut winner = prior.profile.single().unwrap().clone();
    winner.render.fps_cap = Some(30);
    store::save_confirmed(&c.dir, Some(&prior), &winner).unwrap();
    fs::write(&file, &alternate).unwrap();
    let error = c.work(Job(16, library(), 0)).unwrap_err();
    assert!(error.contains("Previous wallpaper restored"), "{error}");
    assert!(root.join("rolled-back").exists());
    assert_eq!(pid(), before);
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, winner);
}

#[test]
fn imported_bytes_are_checked_once_then_restore_and_retry_are_offline() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("Storm - abc123.glsl");
    let source = "// Source: https://www.shadertoy.com/view/abc123\nvoid mainImage() {}\n";
    let mut c = quiet_fixture(root);
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    let apply = || {
        Action::Apply(
            ShaderSource::Imported(file.clone(), blake3::hash(source.as_bytes())),
            DisplayTarget::All,
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            100,
        )
    };
    fs::write(&file, "swapped").unwrap();
    assert!(
        c.work(Job(2, apply(), 0))
            .unwrap_err()
            .contains("changed before Apply")
    );
    assert!(!root.join("pid").exists() && store::load(&c.dir).unwrap().is_none());
    fs::write(&file, source).unwrap();
    c.work(Job(3, apply(), 0)).unwrap();
    assert_eq!(
        store::load(&c.dir)
            .unwrap()
            .unwrap()
            .profile
            .legacy_glsl()
            .unwrap()
            .shader_source,
        source
    );
    drop(c);
    fs::remove_file(file).unwrap();
    let mut c = quiet_fixture(root);
    fs::write(root.join("absent"), "").unwrap();
    fs::remove_file(root.join("source")).unwrap();
    c.work(Job(4, Action::Restore, 0)).unwrap();
    assert!(c.active.shared().is_none());
    assert_eq!(fs::read_to_string(root.join("source")).unwrap(), source);
    fs::remove_file(root.join("absent")).unwrap();
    fs::remove_file(root.join("source")).unwrap();
    c.work(Job(5, Action::Retry, 0)).unwrap();
    assert!(c.active.shared().is_some());
    assert_eq!(fs::read_to_string(root.join("source")).unwrap(), source);
}

#[test]
fn resolved_audio_survives_preference_changes_restart_restore_and_retry() {
    use crate::audio_preferences::{Global, Override, Store, resolve};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("music.glsl");
    fs::write(&path, "music").unwrap();
    let mut c = quiet_fixture(root);
    let mut prefs = Store::load(&c.dir);
    let global = Global {
        audio: AudioMode::SystemPlayback,
        audio_app: None,
        recipe: AudioRecipe::SoftGlow,
        controls: AudioControls {
            time_reactive: true,
            visual_reactive: true,
            ..Default::default()
        },
        beat_clock: Default::default(),
    };
    prefs.save_global(global.clone()).unwrap();
    let mut item = Override {
        visual_strength_percent: Some(205),
        recipe_strength_percent: Some(44),
        ..Default::default()
    };
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    let mut pid = String::new();
    for (id, glow) in [(2, 44), (3, 45)] {
        item.recipe_strength_percent = Some(glow);
        prefs.save_item(&path, item.clone()).unwrap();
        let (mode, recipe, controls) = resolve(&global, &prefs.item(&path));
        c.work(Job(
            id,
            Action::Apply(
                ShaderSource::Library(path.clone()),
                DisplayTarget::All,
                Default::default(),
                mode,
                recipe,
                controls,
                Default::default(),
                Default::default(),
                None,
                100,
            ),
            0,
        ))
        .unwrap();
        let next = fs::read_to_string(root.join("pid")).unwrap();
        assert_ne!(pid, next, "strength-only change must restart");
        pid = next;
        let saved = store::load(&c.dir).unwrap().unwrap();
        assert_eq!(
            saved.profile.legacy_glsl().unwrap().audio_controls,
            controls
        );
        let witness = crate::recovery::Intent::for_wallpaper(Some(&saved), &saved.profile).unwrap();
        let mut other = saved.clone();
        let store::Engine::PaperToy { audio, .. } = &mut other.profile.single_mut().unwrap().engine
        else {
            panic!()
        };
        audio.controls.recipe_strength_percent += 1;
        assert!(witness.check(Some(&other)).is_err());
    }
    let expected = "--all-displays --audio-reactive --audio-time-reactive --audio-time-strength 1.35 --audio-visual-reactive --audio-visual-strength 2.05 --audio-recipe soft-glow --audio-recipe-strength 0.45";
    let argv = || {
        fs::read_to_string(root.join("argv"))
            .unwrap()
            .replace('\n', " ")
    };
    assert_eq!(argv(), expected);
    drop(c);
    prefs.save_global(Global::default()).unwrap();
    prefs
        .save_item(
            &path,
            Override {
                audio: Some(AudioMode::Off),
                ..Default::default()
            },
        )
        .unwrap();
    fs::remove_file(&path).unwrap();
    let mut c = quiet_fixture(root);
    fs::write(root.join("absent"), "").unwrap();
    c.work(Job(4, Action::Restore, 0)).unwrap();
    assert!(c.active.shared().is_none());
    assert_eq!(argv(), expected);
    fs::remove_file(root.join("absent")).unwrap();
    fs::remove_file(root.join("argv")).unwrap();
    c.work(Job(5, Action::Retry, 0)).unwrap();
    assert!(c.active.shared().is_some());
    assert_eq!(argv(), expected);
}

#[test]
fn quiet_persists_without_a_confirmed_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    assert!(!c.dir.exists() && c.quiet() == Quiet::Off);
    assert!(c.work(Job(1, Action::SetQuiet(true), 0)).is_ok());
    assert!(crate::quiet::enabled(&c.dir).unwrap());
    assert!(!c.dir.join(store::PROFILE_FILENAME).exists());
    drop(c);

    let mut c = quiet_fixture(root);
    assert_eq!(c.quiet(), Quiet::On);
    assert!(c.work(Job(1, Action::LoginRestore, 0)).is_ok());
    assert!(c.work(Job(2, Action::SetQuiet(false), 0)).is_ok());
    assert!(!crate::quiet::enabled(&c.dir).unwrap());
    assert!(!c.dir.join(store::PROFILE_FILENAME).exists() && !root.join("pid").exists());
}

#[test]
fn quiet_saves_before_teardown_and_exit_requires_explicit_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let c = quiet_fixture(root);
    let dir = c.dir.clone();
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    let saved = seed("'test-output'")
        + "audio = 'system-playback'\nrecipe = 'soft-glow'\n[last_confirmed.audio_controls]\ntime_reactive=true\nrecipe_strength_percent=45\n";
    fs::write(&disk, &saved).unwrap();
    let (jobs, incoming) = mpsc::channel();
    let (reports, responses) = mpsc::channel();
    let worker = std::thread::spawn(move || c.run(incoming, |r| reports.send(r).unwrap()));
    let step = |id, action, epoch| {
        jobs.send(Job(id, action, epoch)).unwrap();
        responses.recv_timeout(Duration::from_secs(5)).unwrap()
    };
    assert!(step(1, Action::Restore, 0).playback == Playback::Running);
    assert!(
        fs::read_to_string(root.join("argv"))
            .unwrap()
            .contains("--audio-time-reactive")
    );
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    let process = Path::new("/proc").join(&pid);
    let unchanged = step(2, Action::SetQuiet(false), 0);
    assert_eq!(unchanged.quiet_epoch, 0);
    assert!(
        unchanged.quiet == Quiet::Off
            && unchanged.playback == Playback::Running
            && process.exists()
    );

    let on = step(3, Action::SetQuiet(true), 0);
    assert!(on.quiet == Quiet::On && on.playback == Playback::Paused && !on.retry);
    assert!(crate::quiet::enabled(&dir).unwrap() && !process.exists());
    assert!(
        step(4, Action::Resume, on.quiet_epoch)
            .text
            .starts_with("Turn off Quiet")
    );
    let off = step(5, Action::SetQuiet(false), on.quiet_epoch);
    assert!(off.quiet == Quiet::Off && off.playback == Playback::Paused);
    assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    assert!(step(6, Action::Resume, off.quiet_epoch).playback == Playback::Running);
    assert_ne!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    let on = step(7, Action::SetQuiet(true), off.quiet_epoch);
    let stale = step(8, Action::ResumeFromQuiet, off.quiet_epoch);
    assert!(stale.quiet == Quiet::On && stale.playback == Playback::Paused);
    assert!(stale.text.starts_with("Quiet mode changed"));
    let resumed = step(9, Action::ResumeFromQuiet, on.quiet_epoch);
    assert!(resumed.quiet == Quiet::Off && resumed.playback == Playback::Running);
    assert!(!crate::quiet::enabled(&dir).unwrap());
    assert!(
        step(10, Action::ResumeFromQuiet, resumed.quiet_epoch)
            .text
            .contains("Cannot resume from Quiet mode")
    );
    assert_eq!(fs::read_to_string(&disk).unwrap(), saved);
    drop(jobs);
    worker.join().unwrap();
}

#[test]
fn resume_from_quiet_loads_saved_wallpaper_when_idle_after_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("config");
    crate::quiet::set_enabled(&dir, true).unwrap();
    let saved = seed("'test-output'");
    let disk = dir.join(store::PROFILE_FILENAME);
    fs::write(&disk, &saved).unwrap();
    let mut c = quiet_fixture(root);
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    let r = c.report(1, String::new(), false);
    assert_eq!(
        (r.quiet, r.playback, r.has_saved_wallpaper),
        (Quiet::On, Playback::Idle, true)
    );
    assert!(c.work(Job(2, Action::Resume, r.quiet_epoch)).is_err());
    c.work(Job(3, Action::ResumeFromQuiet, r.quiet_epoch))
        .unwrap();
    assert_eq!(
        c.report(3, String::new(), false).playback,
        Playback::Running
    );
    assert_eq!(c.quiet(), Quiet::Off);
    assert_eq!(fs::read_to_string(disk).unwrap(), saved);
}

fn apply_from_quiet(action: Action) -> Action {
    Action::ExitQuietThen(Box::new(action))
}

#[test]
fn scene_requires_fresh_microphone_consent_even_for_an_identical_running_wallpaper() {
    for independent in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut c = if independent {
            multi_fixture(root)
        } else {
            quiet_fixture(root)
        };
        let first = if independent {
            c.work(Job(
                1,
                monitor_apply(root, "DP-2", "silent", AudioMode::Off, 100, None),
                0,
            ))
            .unwrap();
            monitor_apply(root, "DP-1", "music", AudioMode::Microphone, 67, None)
        } else {
            audio_apply(root, AudioMode::Microphone, 67)
        };
        assert!(
            c.work(Job(2, first, 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
        let scene = c.saved.as_ref().unwrap().profile.clone();
        let launcher = c.dir.join("launcher.toml");
        let before = fs::read(&launcher).unwrap();
        fs::remove_file(root.join(if independent {
            "DP-1.glsl"
        } else {
            "music.glsl"
        }))
        .unwrap();
        let action = || Action::ApplyScene(scene.clone());
        assert!(
            c.work(Job(4, action(), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        assert_eq!(
            c.report(4, String::new(), false)
                .microphone_prompt
                .unwrap()
                .0,
            4
        );
        assert_eq!(fs::read(&launcher).unwrap(), before);
        c.work(Job(5, Action::CancelMicrophone, 0)).unwrap();
        assert!(
            c.work(Job(6, Action::ConfirmMicrophone(4), 0))
                .unwrap_err()
                .contains("expired")
        );
        assert_eq!(fs::read(&launcher).unwrap(), before);
        assert!(
            c.work(Job(7, action(), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        c.work(Job(8, Action::ConfirmMicrophone(7), 0)).unwrap();
        assert_eq!(c.report(8, String::new(), false).confirmed_apply, Some(7));
        assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, scene);
        assert!(
            c.work(Job(9, Action::ConfirmMicrophone(7), 0))
                .unwrap_err()
                .contains("expired")
        );
    }
}

#[test]
fn scene_respects_quiet_cas_unavailable_and_one_shot_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut c = quiet_fixture(root);
    let mut p = crate::scenes::tests::shader();
    let store::Engine::PaperToy { audio, .. } = &mut p.engine else {
        unreachable!()
    };
    audio.mode = AudioMode::Microphone;
    let scene = || Action::ApplyScene(p.clone().into());
    c.work(Job(1, Action::SetQuiet(true), 0)).unwrap();
    let epoch = c.quiet.epoch;
    assert!(
        c.work(Job(2, scene(), epoch))
            .unwrap_err()
            .contains("Turn off Quiet")
    );
    assert!(
        c.work(Job(3, apply_from_quiet(scene()), epoch - 1))
            .is_err()
    );
    assert_eq!(c.quiet(), Quiet::On);
    let file = c.dir.join(crate::quiet::FILENAME);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    c.refresh_quiet();
    assert_eq!(c.quiet(), Quiet::Unavailable);
    assert!(
        c.work(Job(4, apply_from_quiet(scene()), c.quiet.epoch))
            .is_err()
    );
    assert!(!root.join("pid").exists());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    c.refresh_quiet();
    assert!(
        c.work(Job(5, apply_from_quiet(scene()), c.quiet.epoch))
            .unwrap_err()
            .contains("confirm microphone")
    );
    assert_eq!(c.quiet(), Quiet::Off);
    assert!(!root.join("pid").exists() && !c.dir.join("launcher.toml").exists());
    let prompt_epoch = c.quiet.epoch;
    crate::quiet::set_enabled(&c.dir, true).unwrap();
    crate::quiet::set_enabled(&c.dir, false).unwrap();
    assert!(
        c.work(Job(6, Action::ConfirmMicrophone(5), prompt_epoch))
            .is_err()
    );
    assert!(!root.join("pid").exists() && !c.dir.join("launcher.toml").exists());
    assert!(
        c.work(Job(7, scene(), c.quiet.epoch))
            .unwrap_err()
            .contains("confirm microphone")
    );
    c.work(Job(8, Action::ConfirmMicrophone(7), c.quiet.epoch))
        .unwrap();
    assert_eq!(
        store::load(&c.dir).unwrap().unwrap().profile,
        WallpaperProfile::from(p)
    );
    assert!(root.join("pid").exists());
}

#[test]
fn scene_restores_all_monitor_slots_and_rolls_back_a_rejected_trial() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut c = multi_fixture(root);
    for (id, output) in [(1, "DP-1"), (2, "DP-2")] {
        c.work(Job(
            id,
            monitor_apply(root, output, output, AudioMode::Off, 74, None),
            0,
        ))
        .unwrap();
    }
    let scene = c.saved.as_ref().unwrap().profile.clone();
    c.work(Job(3, Action::Pause, 0)).unwrap();
    c.topology.publish(["DP-2".into()]);
    let launcher = c.dir.join("launcher.toml");
    let before = fs::read(&launcher).unwrap();
    assert!(
        c.work(Job(4, Action::ApplyScene(scene.clone()), 0))
            .unwrap()
            .contains("DP-1")
    );
    assert!(!c.active.is_running());
    assert_eq!(fs::read(&launcher).unwrap(), before);
    c.topology.publish(["DP-1".into(), "DP-2".into()]);
    c.work(Job(5, Action::Retry, 0)).unwrap();
    let report = c.report(5, String::new(), false);
    assert_eq!(
        report.running_outputs,
        BTreeSet::from(["DP-1".to_owned(), "DP-2".to_owned()])
    );
    assert_eq!(report.wallpaper_profile, Some(scene.clone()));
    let before = fs::read(&launcher).unwrap();
    let mut rejected = scene.clone();
    let WallpaperProfile::Independent { assignments, .. } = &mut rejected else {
        unreachable!()
    };
    for (output, source) in [("DP-1", "changed"), ("DP-2", "reject")] {
        let assignment = assignments.get_mut(output).unwrap();
        assignment.engine = with_source(&assignment.launch(output), source).engine;
    }
    assert!(c.work(Job(6, Action::ApplyScene(rejected), 0)).is_err());
    assert_eq!(fs::read(&launcher).unwrap(), before);
    assert_eq!(c.saved.as_ref().unwrap().profile, scene);
    assert_eq!(c.report(6, String::new(), false).running_outputs.len(), 2);
}

#[test]
fn legacy_named_scene_recall_preserves_v3_and_replaces_the_assignment_set() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut c = multi_fixture(root);
    c.work(Job(
        1,
        monitor_apply(root, "DP-2", "separate", AudioMode::Off, 76, None),
        0,
    ))
    .unwrap();
    let named = ConfirmedProfile {
        selected_output: DisplayTarget::Named("DP-1".into()),
        ..crate::scenes::tests::shader()
    };
    c.work(Job(2, Action::ApplyScene(named.clone().into()), 0))
        .unwrap();
    let saved = store::load(&c.dir).unwrap().unwrap();
    assert!(saved.is_v3());
    let WallpaperProfile::Independent { assignments, .. } = saved.profile else {
        unreachable!()
    };
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments["DP-1"].launch("DP-1"), named);
    assert_eq!(
        c.report(2, String::new(), false).running_outputs,
        BTreeSet::from(["DP-1".to_owned()])
    );
}

#[test]
fn performance_knobs_preserve_legacy_native_wallpaper_when_adding_a_monitor() {
    use crate::performance::Knob;
    for paperx in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut c = multi_fixture(root);
        c.paperx_renderer = Some(crate::paperx::mock_binary(root));
        c.pipes_renderer = Some(crate::pipes::mock_binary(root));
        let (mut profile, knob, pid_file) = if paperx {
            (
                crate::paperx::fixture("glmatrix"),
                Knob::Xglow,
                "paperx-pid",
            )
        } else {
            (crate::pipes::fixture(), Knob::PipesSpeed, "native")
        };
        profile.selected_output = DisplayTarget::Named("DP-1".into());
        let apply = if paperx {
            Action::ApplyPaperX
        } else {
            Action::ApplyPipes
        };
        c.work(Job(1, apply(profile.clone()), 0)).unwrap();
        assert!(matches!(
            c.saved.as_ref().unwrap().profile,
            WallpaperProfile::LegacyNamed(_)
        ));
        let pid = fs::read_to_string(root.join(pid_file)).unwrap();
        c.performance_knobs(None, [(knob, 0.75)].into()).unwrap();
        let peer = |shader| monitor_apply(root, "DP-2", shader, AudioMode::Off, 100, None);
        let fail_start = root.join("fail-start-DP-2");
        fs::write(&fail_start, "").unwrap();
        assert!(c.work(Job(2, peer("reject"), 0)).is_err());
        fs::remove_file(fail_start).unwrap();
        assert!(matches!(c.active, ActiveSet::Shared(Some(_))));
        assert_eq!(fs::read_to_string(root.join(pid_file)).unwrap(), pid);
        c.work(Job(3, peer("silent"), 0)).unwrap();
        assert_eq!(
            c.report(3, String::new(), false).running_outputs,
            BTreeSet::from(["DP-1".into(), "DP-2".into()])
        );
        let peer_pid = monitor_pid(root, "DP-2");
        assert!(Path::new("/proc").join(&pid).exists());
        assert_eq!(fs::read_to_string(root.join(pid_file)).unwrap(), pid);
        let slot = &c.active.named_mut().unwrap()["DP-1"];
        assert_eq!(slot.applied, profile);
        assert!(!slot.keeps_confirmed(&profile));
        let result = ipc_job(&mut c, 4, Action::Resume, Some("DP-1"));
        assert_eq!(result["ok"], true, "{result}");
        assert!(!Path::new("/proc").join(pid).exists());
        assert!(c.active.named_mut().unwrap()["DP-1"].keeps_confirmed(&profile));
        assert!(peer_pid.exists());
        assert_eq!(monitor_pid(root, "DP-2"), peer_pid);
    }
}

#[test]
fn performance_knob_missing_ack_is_restored_by_resume() {
    use crate::performance::Knob;
    for independent in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut c = multi_fixture(root);
        c.paperx_renderer = Some(crate::paperx::mock_binary(root));
        let mut profile = crate::paperx::fixture("glmatrix");
        let target = independent.then_some("DP-1");
        if let Some(key) = target {
            profile.selected_output = DisplayTarget::Named(key.into());
        }
        let action = Action::ApplyPaperX(profile);
        c.work(Job(
            1,
            if independent {
                Action::PerMonitor(Box::new(action))
            } else {
                action
            },
            0,
        ))
        .unwrap();
        let pid_file = root.join("paperx-pid");
        let pid = fs::read_to_string(&pid_file).unwrap();
        let args = paperx_launch_settings(root);
        let launcher = fs::read(c.dir.join("launcher.toml")).unwrap();
        fs::write(root.join("stall-fx"), "").unwrap();
        let knobs = || [(Knob::Xglow, 0.75)].into();
        let err = c
            .performance_knobs(target.map(str::to_owned), knobs())
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            fs::read_to_string(root.join("paperx-live-fx"))
                .unwrap()
                .contains("glow=0.75")
        );
        assert!(Path::new("/proc").join(&pid).exists());
        assert!(
            c.performance_knobs(target.map(str::to_owned), knobs())
                .unwrap_err()
                .contains("unconfirmed")
        );
        let result = ipc_job(&mut c, 2, Action::Resume, target);
        assert_eq!(result["ok"], true, "{result}");
        assert!(!Path::new("/proc").join(&pid).exists());
        assert_ne!(fs::read_to_string(pid_file).unwrap(), pid);
        assert_eq!(paperx_launch_settings(root), args);
        assert_eq!(fs::read(c.dir.join("launcher.toml")).unwrap(), launcher);
        let result = ipc_job(&mut c, 3, Action::Resume, target);
        assert!(result.to_string().contains("already running"), "{result}");
    }
}

fn paperx_launch_settings(root: &Path) -> String {
    let launch = fs::read_to_string(root.join("paperx-args")).unwrap();
    let mut args = launch.lines();
    let mut settings = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--status-fd" {
            assert!(args.next().unwrap().parse::<u32>().is_ok());
        } else {
            settings.push(arg);
        }
    }
    settings.join("\n")
}

#[test]
fn performance_knobs_require_fresh_mic_consent_when_restoring_confirmed_settings() {
    use crate::performance::Knob;
    for independent in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut c = multi_fixture(root);
        c.paperx_renderer = Some(crate::paperx::mock_binary(root));
        fs::write(root.join("allow-audio"), "").unwrap();
        let target = independent.then_some("DP-1");
        let mut profile = crate::paperx::fixture("glmatrix");
        if let Some(key) = target {
            profile.selected_output = DisplayTarget::Named(key.into());
        }
        let store::Engine::PaperX { settings } = &mut profile.engine else {
            unreachable!()
        };
        settings.audio_mode = AudioMode::Microphone;
        let apply = || {
            let action = Action::ApplyPaperX(profile.clone());
            if independent {
                Action::PerMonitor(Box::new(action))
            } else {
                action
            }
        };
        assert!(
            c.work(Job(1, apply(), 0))
                .unwrap_err()
                .contains("microphone")
        );
        c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        let pid_file = root.join("paperx-pid");
        let args = paperx_launch_settings(root);
        let scene = c.saved.as_ref().unwrap().profile.clone();
        for (index, action) in [apply(), Action::ApplyScene(scene), Action::Resume]
            .into_iter()
            .enumerate()
        {
            let id = 3 + 3 * index as u64;
            let pid = fs::read_to_string(&pid_file).unwrap();
            c.performance_knobs(target.map(str::to_owned), [(Knob::Xglow, 0.75)].into())
                .unwrap();
            let reply = ipc_job(&mut c, id, Action::Resume, target);
            assert_eq!(reply["error"]["code"], crate::control::MIC, "{reply}");
            assert!(
                c.work(Job(id + 1, action, 0))
                    .unwrap_err()
                    .contains("microphone")
            );
            assert_eq!(fs::read_to_string(&pid_file).unwrap(), pid);
            assert!(Path::new("/proc").join(&pid).exists());
            c.work(Job(id + 2, Action::ConfirmMicrophone(id + 1), 0))
                .unwrap();
            assert!(!Path::new("/proc").join(&pid).exists());
            assert_eq!(paperx_launch_settings(root), args);
        }
        assert_eq!(
            fs::read_to_string(root.join("paperx-mic-starts"))
                .unwrap()
                .lines()
                .count(),
            4
        );
    }
}

#[test]
fn explicit_apply_exits_quiet_for_all_wallpaper_engines_and_per_monitor() {
    use crate::{
        catalog::Listing,
        settings::{Settings, Workspace, view},
    };

    for (engine, workspace, per_monitor, pid) in [
        ("GLSL", Workspace::Local, false, "pid"),
        ("Pipes", Workspace::Pipes, false, "native"),
        ("MilkDrop", Workspace::Drop, false, "drop-pid"),
        ("Per Monitor", Workspace::Local, true, "pid-DP-1"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = match (workspace, per_monitor) {
            (Workspace::Pipes, _) => pipes_fixture(root),
            (Workspace::Drop, _) => drop_fixture(root),
            (_, true) => multi_fixture(root),
            _ => quiet_fixture(root),
        };
        let (worker, jobs) = mpsc::sync_channel(1);
        let shader = root.join("new.glsl");
        fs::write(&shader, "fixture shader").unwrap();
        let mut ui = Settings {
            worker: Some(worker),
            generation: 1,
            window_open: true,
            per_monitor,
            outputs: vec!["DP-1".into()],
            output: Some(if per_monitor {
                DisplayTarget::Named("DP-1".into())
            } else {
                DisplayTarget::All
            }),
            pipes_renderer: c.pipes_renderer.clone(),
            drop_renderer: c.drop_renderer.clone(),
            ..Default::default()
        };
        c.work(Job(1, Action::SetQuiet(true), 0)).unwrap();
        let epoch = c.quiet.epoch;
        ui.report(c.report(1, String::new(), false));
        ui.refresh(Arc::new(Listing {
            files: vec![shader],
            ..Default::default()
        }));
        ui.switch_workspace(workspace);
        let mut rt = rune::Runtime::new(ui, view, (1100., 850.), rune::Env::new(true, 1.));
        rt.frame(0.);
        let label = if per_monitor {
            "Apply to DP-1 (exit Quiet)"
        } else {
            "Apply (exit Quiet)"
        };
        assert!(
            rt.accessibility_tree()
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label) && !node.is_disabled()),
            "{engine}"
        );
        assert!(!root.join(pid).exists());
        let (x, y) = rt.find("Apply wallpaper").expect("Apply control");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        let job = jobs
            .try_recv()
            .unwrap_or_else(|_| panic!("{engine}: Apply did not queue"));
        assert!(matches!(&job, Job(2, Action::ExitQuietThen(_), seen) if *seen == epoch));
        c.work(job).unwrap_or_else(|why| panic!("{engine}: {why}"));
        assert!(root.join(pid).exists(), "{engine}");
        let r = c.report(2, String::new(), false);
        assert_eq!(
            (r.quiet, r.playback),
            (Quiet::Off, Playback::Running),
            "{engine}"
        );
        assert_eq!(r.quiet_epoch, epoch + 1);
        assert!(!crate::quiet::enabled(&c.dir).unwrap());
        assert!(store::load(&c.dir).unwrap().is_some());
    }
}

#[test]
fn explicit_apply_exits_quiet_but_still_requires_one_shot_microphone_consent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    let apply = || audio_apply(root, AudioMode::Microphone, 100);
    assert!(c.work(Job(1, apply(), 0)).is_err());
    c.work(Job(2, Action::SetQuiet(true), 0)).unwrap();
    let epoch = c.quiet.epoch;
    for action in [
        apply(),
        Action::Resume,
        Action::Retry,
        Action::ConfirmMicrophone(1),
    ] {
        assert!(
            c.work(Job(3, action, epoch))
                .unwrap_err()
                .starts_with("Turn off Quiet")
        );
    }
    assert_eq!(c.quiet(), Quiet::On);
    assert!(
        c.work(Job(4, apply_from_quiet(apply()), epoch))
            .unwrap_err()
            .contains("confirm microphone")
    );
    let r = c.report(4, String::new(), false);
    assert_eq!(
        (r.quiet, r.playback, r.running_audio),
        (Quiet::Off, Playback::Idle, None)
    );
    assert_eq!(r.microphone_prompt.unwrap().0, 4);
    assert!(!root.join("pid").exists() && store::load(&c.dir).unwrap().is_none());
    c.work(Job(5, Action::ConfirmMicrophone(4), r.quiet_epoch))
        .unwrap();
    assert_eq!(paper(&c).audio, AudioMode::Microphone);
    assert!(
        c.work(Job(6, Action::ConfirmMicrophone(4), r.quiet_epoch))
            .unwrap_err()
            .contains("expired")
    );
}

#[test]
fn explicit_apply_refuses_stale_invalid_and_unavailable_quiet_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    let apply = || apply_from_quiet(audio_apply(root, AudioMode::Off, 100));
    c.work(Job(1, Action::SetQuiet(true), 0)).unwrap();
    let epoch = c.quiet.epoch;
    assert!(
        c.work(Job(2, apply(), 0))
            .unwrap_err()
            .starts_with("Quiet mode changed")
    );
    for action in [
        Action::Resume,
        Action::ConfirmMicrophone(1),
        Action::PerMonitor(Box::new(Action::Pause)),
        apply(),
    ] {
        assert!(
            c.work(Job(3, apply_from_quiet(action), epoch))
                .unwrap_err()
                .contains("Only an explicit wallpaper Apply")
        );
    }
    assert_eq!(c.quiet(), Quiet::On);
    let marker = c.dir.join(crate::quiet::FILENAME);
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
    c.refresh_quiet();
    assert_eq!(c.quiet(), Quiet::Unavailable);
    for action in [apply(), Action::ResumeFromQuiet] {
        assert!(
            c.work(Job(4, action, c.quiet.epoch))
                .unwrap_err()
                .contains("unavailable")
        );
    }
    assert_eq!(fs::read(&marker).unwrap(), b"on\n");
    assert!(!root.join("pid").exists());
    fs::set_permissions(marker, fs::Permissions::from_mode(0o600)).unwrap();
    c.refresh_quiet();
    c.work(Job(5, apply(), c.quiet.epoch)).unwrap();
    assert_eq!(c.quiet(), Quiet::Off);
    assert!(root.join("pid").exists());
}

#[test]
fn quiet_exit_rejects_monitor_assignment_edits_without_starting_playback() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = multi_fixture(root);
    c.work(Job(1, Action::SetQuiet(true), 0)).unwrap();
    let before = crate::quiet::snapshot(&c.dir).unwrap();
    let epoch = c.quiet.epoch;
    for action in [
        Action::MoveAudio("DP-1".into()),
        Action::CopyShared,
        Action::RemoveAssignment("DP-1".into()),
    ] {
        let error = c.work(Job(2, apply_from_quiet(action), epoch)).unwrap_err();
        assert!(
            error.contains("Only an explicit wallpaper Apply"),
            "{error}"
        );
        assert_eq!(c.quiet(), Quiet::On);
        assert_eq!(crate::quiet::snapshot(&c.dir).unwrap(), before);
        assert!(!c.active.is_running() && !root.join("argv").exists());
    }
}

#[test]
fn quiet_apply_preflight_rejects_bad_inputs_without_changing_quiet() {
    for (case, expected) in [
        ("missing shader", "Cannot read"),
        ("changed digest", "Imported shader changed"),
        ("busy gate", "Another wallpaper transaction"),
        ("invalid profile", "FPS"),
        ("invalid monitor profile", "FPS"),
        ("missing Drop deck", "missing.milk"),
        ("missing monitor Drop deck", "missing.milk"),
        ("missing startup directory", "Cannot stage wallpaper"),
        (
            "missing monitor startup directory",
            "Cannot stage wallpaper",
        ),
        ("changed profile on disk", "Recovery needed"),
        ("storage revision exhausted", "revision"),
        (
            "disconnected monitor",
            "Reconnect it and choose Apply again",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = if case.contains("Drop") {
            drop_fixture(root)
        } else {
            multi_fixture(root)
        };
        if case == "storage revision exhausted" {
            private_dir(&c.dir).unwrap();
            fs::write(
                c.dir.join(store::PROFILE_FILENAME),
                seed("'DP-1'").replace("revision = 7", &format!("revision = {}", i64::MAX)),
            )
            .unwrap();
            c.work(Job(1, Action::LoadDraft, 0)).unwrap();
        }
        c.work(Job(2, Action::SetQuiet(true), 0)).unwrap();
        let before = crate::quiet::snapshot(&c.dir).unwrap();
        let epoch = c.quiet.epoch;
        let _busy = (case == "busy gate").then(|| c.playback_gate().unwrap());
        let mut action = audio_apply(root, AudioMode::Off, 100);
        match case {
            "missing shader" => fs::remove_file(root.join("music.glsl")).unwrap(),
            "changed digest" => {
                let Action::Apply(source, ..) = &mut action else {
                    unreachable!()
                };
                *source =
                    ShaderSource::Imported(root.join("music.glsl"), blake3::hash(b"old bytes"));
            }
            "invalid profile" | "invalid monitor profile" => {
                let mut p = crate::pipes::fixture();
                p.render.fps_cap = Some(0);
                p.selected_output = DisplayTarget::Named("DP-1".into());
                action = Action::ApplyPipes(p);
            }
            "missing Drop deck" | "missing monitor Drop deck" => {
                let mut p = drop_with_deck_b(&root.join("missing.milk"));
                p.selected_output = DisplayTarget::Named("DP-1".into());
                action = Action::ApplyDrop(p);
            }
            "missing startup directory" | "missing monitor startup directory" => {
                c.runtime = root.join("missing")
            }
            "changed profile on disk" => {
                fs::write(c.dir.join(store::PROFILE_FILENAME), seed("'DP-1'")).unwrap()
            }
            "disconnected monitor" => c.topology.publish(["DP-2".into()]),
            _ => (),
        }
        if case.contains("monitor") {
            if let Action::Apply(_, output, ..) = &mut action {
                *output = DisplayTarget::Named("DP-1".into());
            }
            action = Action::PerMonitor(Box::new(action));
        }
        let error = c.work(Job(3, apply_from_quiet(action), epoch)).unwrap_err();
        assert!(error.contains(expected), "{case}: {error}");
        assert_eq!(c.quiet(), Quiet::On, "{case}");
        assert_eq!(crate::quiet::snapshot(&c.dir).unwrap(), before, "{case}");
        assert_eq!(c.quiet.epoch, epoch, "{case}");
        assert!(
            !c.active.is_running() && c.microphone_prompt.is_none(),
            "{case}"
        );
        for pid in ["pid", "pid-DP-1", "pid-_shared", "native", "drop-pid"] {
            assert!(!root.join(pid).exists(), "{case}: must not spawn {pid}");
        }
    }
}

#[test]
fn quiet_apply_startup_error_reports_quiet_off_without_restoring_it() {
    for per_monitor in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = if per_monitor {
            multi_fixture(root)
        } else {
            drop_fixture(root)
        };
        let action = if per_monitor {
            fs::write(root.join("fail-start-DP-1"), "").unwrap();
            monitor_apply(root, "DP-1", "source", AudioMode::Off, 100, None)
        } else {
            fs::write(root.join("drop-error"), "").unwrap();
            Action::ApplyDrop(crate::drop::fixture())
        };
        c.work(Job(1, Action::SetQuiet(true), 0)).unwrap();
        let epoch = c.quiet.epoch;
        let error = c.work(Job(2, apply_from_quiet(action), epoch)).unwrap_err();
        assert!(error.starts_with("Quiet mode is now off. "), "{error}");
        assert!(
            error.contains(if per_monitor { "renderer" } else { "BadPreset" }),
            "{error}"
        );
        assert_eq!(c.quiet(), Quiet::Off);
        assert!(!crate::quiet::enabled(&c.dir).unwrap());
        assert!(!c.active.is_running() && store::load(&c.dir).unwrap().is_none());
        let name = if per_monitor { "pid-DP-1" } else { "drop-pid" };
        let pid = fs::read_to_string(root.join(name)).unwrap();
        assert!(!Path::new("/proc").join(pid).exists());
    }
}

#[test]
fn explicit_apply_cannot_publish_over_a_concurrent_off_on_cycle() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    let apply = || apply_from_quiet(audio_apply(root, AudioMode::Off, 100));
    c.work(Job(1, Action::SetQuiet(true), 0)).unwrap();
    let before = crate::quiet::snapshot(&c.dir).unwrap();
    c.before_quiet_publication = Some(Box::new(move |dir| {
        crate::quiet::set_enabled(dir, false).unwrap();
        crate::quiet::set_enabled(dir, true).unwrap();
        assert_ne!(crate::quiet::snapshot(dir).unwrap(), before);
    }));
    let epoch = c.quiet.epoch;
    assert!(
        c.work(Job(2, apply(), epoch))
            .unwrap_err()
            .contains("Quiet mode changed")
    );
    assert_eq!(c.quiet(), Quiet::On);
    assert!(crate::quiet::enabled(&c.dir).unwrap());
    assert!(!root.join("pid").exists() && store::load(&c.dir).unwrap().is_none());
    c.work(Job(3, apply(), c.quiet.epoch)).unwrap();
    assert_eq!(c.quiet(), Quiet::Off);
    assert!(root.join("pid").exists());
}

#[test]
fn resume_from_quiet_cannot_publish_over_a_new_cycle() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    c.work(Job(2, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    c.work(Job(3, Action::SetQuiet(true), 0)).unwrap();
    let saved = fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap();
    fs::remove_file(root.join("pid")).unwrap();
    let original = c.quiet.identity;
    let mut other = Controller::new(
        c.bin.clone(),
        c.runtime.clone(),
        c.dir.clone(),
        Default::default(),
    );
    c.before_quiet_publication = Some(Box::new(move |dir| {
        // Runs after the resuming controller's final epoch check and before
        // its locked compare-and-write, so the race cannot depend on timing.
        other
            .work(Job(1, Action::SetQuiet(false), other.quiet.epoch))
            .unwrap();
        other
            .work(Job(2, Action::SetQuiet(true), other.quiet.epoch))
            .unwrap();
        assert_ne!(crate::quiet::snapshot(dir).unwrap().identity, original);
    }));
    let why = c
        .work(Job(4, Action::ResumeFromQuiet, c.quiet.epoch))
        .unwrap_err();
    assert!(why.contains("Quiet mode changed"), "{why}");
    assert!(crate::quiet::enabled(&c.dir).unwrap());
    assert_ne!(c.quiet.identity, original);
    assert_eq!(c.quiet(), Quiet::On);
    assert!(c.paused && c.active.shared().is_none() && !root.join("pid").exists());
    assert_eq!(
        fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap(),
        saved
    );
}

#[test]
fn resume_from_quiet_never_starts_microphone_without_a_fresh_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    assert!(
        c.work(Job(2, audio_apply(root, AudioMode::Microphone, 100), 0))
            .is_err()
    );
    c.work(Job(3, Action::ConfirmMicrophone(2), 0)).unwrap();
    c.work(Job(4, Action::SetQuiet(true), 0)).unwrap();
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    let epoch = c.quiet.epoch;
    assert!(c.work(Job(5, Action::Resume, epoch)).is_err());
    assert!(
        c.work(Job(6, Action::ResumeFromQuiet, epoch))
            .unwrap_err()
            .contains("confirm microphone")
    );
    let r = c.report(6, String::new(), false);
    assert_eq!(
        (r.quiet, r.playback, r.running_audio),
        (Quiet::Off, Playback::Paused, None)
    );
    assert_eq!(r.microphone_prompt.unwrap().0, 6);
    assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    assert!(
        c.work(Job(7, Action::ConfirmMicrophone(2), r.quiet_epoch))
            .is_err()
    );
    assert!(c.active.shared().is_none());
    assert!(c.work(Job(8, Action::Resume, r.quiet_epoch)).is_err());
    c.work(Job(9, Action::ConfirmMicrophone(8), r.quiet_epoch))
        .unwrap();
    assert_eq!(
        c.report(9, String::new(), false).running_audio,
        Some(AudioMode::Microphone)
    );
}

#[test]
fn quiet_restart_loads_draft_and_clears_parked_retry_instead_of_replaying_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let saved = seed("{policy = 'all'}") + "brightness = 27\n";
    let disk = c.dir.join(store::PROFILE_FILENAME);
    fs::write(&disk, &saved).unwrap();
    fs::write(root.join("absent"), "").unwrap();
    let shader = root.join("new.glsl");
    fs::write(&shader, "new source").unwrap();
    let apply = || {
        Action::Apply(
            ShaderSource::Library(shader.clone()),
            DisplayTarget::All,
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            100,
        )
    };
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    assert!(c.work(Job(2, apply(), 0)).unwrap().contains("Waiting"));
    assert!(c.waiting.is_some() && c.retry);
    c.work(Job(3, Action::SetQuiet(true), 0)).unwrap();
    assert!(c.waiting.is_none() && !c.retry);
    fs::remove_file(root.join("absent")).unwrap();
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    for action in [apply(), Action::Resume, Action::Retry] {
        assert!(
            c.work(Job(4, action, 1))
                .unwrap_err()
                .starts_with("Turn off Quiet")
        );
    }
    drop(c);

    for startup in [Action::Restore, Action::LoginRestore, Action::LoadDraft] {
        let mut c = quiet_fixture(root);
        assert_eq!(c.quiet(), Quiet::On);
        c.work(Job(1, startup, 0)).unwrap();
        assert_eq!(
            c.restored.take().unwrap().6,
            Path::new("/missing/seed.glsl")
        );
        assert_eq!(c.restored_brightness, Some(27));
        assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    }
    let mut c = quiet_fixture(root);
    c.work(Job(1, Action::Restore, 0)).unwrap();
    c.work(Job(2, Action::SetQuiet(false), 0)).unwrap();
    c.work(Job(3, Action::Retry, 1)).unwrap();
    assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    assert_eq!(fs::read_to_string(&disk).unwrap(), saved);
    assert!(
        c.work(Job(4, apply(), 1))
            .unwrap()
            .contains("Confirmed new")
    );
}

#[test]
fn quiet_persistence_errors_reconcile_visible_on_and_off() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = quiet_fixture(tmp.path());
    private_dir(&c.dir).unwrap();
    fs::write(c.dir.join(store::PROFILE_FILENAME), seed("'test-output'")).unwrap();
    c.work(Job(1, Action::Restore, 0)).unwrap();
    assert!(
        c.set_quiet_with(true, |_, _| Err(io::Error::other("write failed")))
            .is_err()
    );
    assert!(c.quiet() == Quiet::Off && c.active.shared().is_some());
    for (enable, state) in [(true, Quiet::On), (false, Quiet::Off)] {
        let why = c
            .set_quiet_with(enable, |dir, enable| {
                crate::quiet::set_enabled(dir, enable)?;
                Err(io::Error::other("injected directory sync failure"))
            })
            .unwrap_err();
        assert!(why.starts_with("Could not save Quiet mode:"));
        assert!(why.contains(state.status()));
        assert_eq!(c.quiet(), state);
        assert!(c.active.shared().is_none());
        assert_eq!(crate::quiet::enabled(&c.dir).unwrap(), enable);
    }
}

#[test]
fn quiet_stops_both_controllers_on_one_profile_and_reports_repair_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let primary_root = root.join("first-display");
    let peer_root = root.join("other-display");
    fs::create_dir(&primary_root).unwrap();
    fs::create_dir(&peer_root).unwrap();
    let primary = quiet_fixture(&primary_root);
    let dir = primary.dir.clone();
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    let saved = seed("'test-output'") + "audio = 'system-playback'\nrecipe = 'soft-glow'\n";
    fs::write(&disk, &saved).unwrap();
    let fixture = quiet_fixture(&peer_root);
    let peer = Controller::new(
        fixture.bin,
        peer_root.clone(),
        dir.clone(),
        Default::default(),
    );
    let start = |c: Controller| {
        let (jobs, incoming) = mpsc::channel();
        let (reports, response) = mpsc::channel();
        let worker = std::thread::spawn(move || c.run(incoming, |r| reports.send(r).unwrap()));
        jobs.send(Job(1, Action::Restore, 0)).unwrap();
        let report = response.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(report.playback == Playback::Running);
        (jobs, response, worker)
    };
    let (one, from_one, first) = start(primary);
    let (two, from_two, other) = start(peer);
    let first_pid = fs::read_to_string(primary_root.join("pid")).unwrap();
    let other_pid = fs::read_to_string(peer_root.join("pid")).unwrap();
    let recv = |rx: &mpsc::Receiver<Report>| rx.recv_timeout(Duration::from_secs(3)).unwrap();
    one.send(Job(2, Action::SetQuiet(true), 0)).unwrap();
    assert_eq!(recv(&from_one).quiet, Quiet::On);
    let notice = recv(&from_two);
    assert!(notice.quiet_event && notice.quiet == Quiet::On && notice.id == 1);
    assert!(notice.playback == Playback::Paused && !notice.retry);
    for pid in [&first_pid, &other_pid] {
        assert!(!Path::new("/proc").join(pid).exists());
    }
    one.send(Job(3, Action::SetQuiet(false), 1)).unwrap();
    let off = recv(&from_one);
    let peer_off = recv(&from_two);
    assert!(off.quiet == Quiet::Off && peer_off.quiet == Quiet::Off && peer_off.quiet_event);
    assert!(off.playback == Playback::Paused && peer_off.playback == Playback::Paused);

    let record = dir.join(crate::quiet::FILENAME);
    fs::write(&record, b"bad").unwrap();
    assert_eq!(recv(&from_one).quiet, Quiet::Unavailable);
    assert_eq!(recv(&from_two).quiet, Quiet::Unavailable);
    assert!(
        from_two.recv_timeout(QUIET_POLL * 3).is_err(),
        "repeated unreadable state churned"
    );
    fs::write(&record, b"off\n").unwrap();
    assert_eq!(recv(&from_one).quiet, Quiet::Off);
    let repaired = recv(&from_two);
    assert!(repaired.quiet_event && repaired.quiet == Quiet::Off);
    assert_eq!(
        fs::read_to_string(primary_root.join("pid")).unwrap(),
        first_pid
    );
    assert_eq!(
        fs::read_to_string(peer_root.join("pid")).unwrap(),
        other_pid
    );
    assert_eq!(fs::read_to_string(&disk).unwrap(), saved);
    drop((one, two));
    first.join().unwrap();
    other.join().unwrap();
}

#[test]
fn quiet_missed_cycle_stops_old_wallpaper_and_rejects_stale_jobs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let c = quiet_fixture(root);
    crate::quiet::set_enabled(&c.dir, true).unwrap();
    crate::quiet::set_enabled(&c.dir, false).unwrap();
    let disk = c.dir.join(store::PROFILE_FILENAME);
    fs::write(&disk, seed("'test-output'")).unwrap();
    let mut c = quiet_fixture(root);
    c.work(Job(1, Action::Restore, 0)).unwrap();
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    let old_record = c.quiet.identity;
    crate::quiet::set_enabled(&c.dir, true).unwrap();
    crate::quiet::set_enabled(&c.dir, false).unwrap();

    let stale = c.work(Job(2, Action::Retry, 0)).unwrap_err();
    assert!(stale.starts_with("Quiet mode changed"));
    assert_eq!(c.quiet(), Quiet::Off);
    assert_ne!(
        c.quiet.identity, old_record,
        "missed cycle kept old identity"
    );
    assert!(!Path::new("/proc").join(&pid).exists() && !c.retry && c.paused);
    assert!(c.work(Job(3, Action::Resume, 0)).is_err());
    c.work(Job(4, Action::Resume, 1)).unwrap();
    assert_ne!(fs::read_to_string(root.join("pid")).unwrap(), pid);
}

#[test]
fn quiet_interrupts_a_stalled_renderer_handshake_without_waiting_for_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let c = quiet_fixture(root);
    let dir = c.dir.clone();
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    let saved = seed("'test-output'");
    fs::write(&disk, &saved).unwrap();
    fs::write(root.join("hold-ready"), "").unwrap();
    let (jobs, incoming) = mpsc::channel();
    let (reports, responses) = mpsc::channel();
    let worker = std::thread::spawn(move || c.run(incoming, |r| reports.send(r).unwrap()));
    jobs.send(Job(1, Action::Restore, 0)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !root.join("at-ready").exists() {
        assert!(Instant::now() < deadline, "fixture never blocked startup");
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    crate::quiet::set_enabled(&dir, true).unwrap();
    let result = responses.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(result.id == 1 && result.quiet == Quiet::On && !result.retry);
    assert!(!Path::new("/proc").join(pid).exists());
    assert_eq!(fs::read_to_string(&disk).unwrap(), saved);
    drop(jobs);
    worker.join().unwrap();
}

#[test]
fn quiet_stops_apply_before_a_held_profile_write_settles() {
    interrupted_save(false, false, SaveInterrupt::Quiet);
}

#[test]
fn quiet_revokes_a_replacement_before_its_held_save_succeeds() {
    interrupted_save(true, false, SaveInterrupt::Quiet);
}

#[test]
fn failed_held_replacement_does_not_restore_until_explicit_resume() {
    interrupted_save(true, true, SaveInterrupt::Quiet);
}

#[test]
fn output_loss_retires_the_renderer_before_its_held_save_succeeds() {
    interrupted_save(true, false, SaveInterrupt::OutputLost);
}

#[test]
fn shutdown_reaps_playback_but_a_detached_writer_keeps_the_gate_until_settlement() {
    interrupted_save(false, false, SaveInterrupt::Shutdown);
}

#[test]
fn peer_library_apply_must_not_spawn_while_shared_profile_writer_is_unsettled() {
    let tmp = tempfile::tempdir().unwrap();
    let a_root = tmp.path().join("a");
    let b_root = tmp.path().join("b");
    fs::create_dir(&a_root).unwrap();
    fs::create_dir(&b_root).unwrap();
    let a = quiet_fixture(&a_root);
    let dir = a.dir.clone();
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    let prior = seed("'test-output'");
    fs::write(&disk, &prior).unwrap();
    let b_bin = quiet_fixture(&b_root).bin;
    let mut b = Controller::new(b_bin, b_root.clone(), dir.clone(), Default::default());
    b.work(Job(1, Action::LoadDraft, 0)).unwrap();
    assert_eq!(b.saved.as_ref().unwrap().revision, 7);
    assert!(b.active.shared().is_none() && !b_root.join("pid").exists());

    let a_shader = a_root.join("a.glsl");
    let b_shader = b_root.join("b.glsl");
    fs::write(&a_shader, "A candidate").unwrap();
    fs::write(&b_shader, "B candidate").unwrap();
    let apply = |shader, audio| {
        Action::Apply(
            ShaderSource::Library(shader),
            DisplayTarget::Named("test-output".into()),
            Default::default(),
            audio,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            store::FULL_BRIGHTNESS,
        )
    };
    let timeout = Duration::from_secs(5);

    std::thread::scope(|scope| {
        let (jobs, incoming) = mpsc::channel();
        let (reports, replies) = mpsc::channel();
        let a_worker = scope.spawn(move || {
            a.run(incoming, |r| {
                let _ = reports.send(r);
            })
        });
        let reply = || replies.recv_timeout(timeout).expect("A controller report");
        jobs.send(Job(1, Action::LoadDraft, 0)).unwrap();
        let loaded = reply();
        assert!(loaded.id == 1 && loaded.quiet == Quiet::Off && loaded.restored.is_some());

        let (entered, held) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let _hook = store::test_hooks::before_next_replace(&dir, move || {
            entered.send(()).map_err(io::Error::other)?;
            blocked
                .recv_timeout(Duration::from_secs(20))
                .map_err(io::Error::other)
        });
        jobs.send(Job(2, apply(a_shader, AudioMode::Off), loaded.quiet_epoch))
            .unwrap();
        held.recv_timeout(timeout)
            .expect("A writer held before rename, after READY");
        let a_pid = fs::read_to_string(a_root.join("pid")).unwrap();
        assert!(Path::new("/proc").join(&a_pid).exists());
        assert_eq!(
            fs::read_to_string(a_root.join("source")).unwrap(),
            "A candidate"
        );
        assert!(matches!(store::load(&dir), Err(StoreError::Busy)));

        crate::quiet::set_enabled(&dir, true).unwrap();
        let a_on = reply();
        assert!(a_on.id == 2 && a_on.quiet_event && a_on.quiet == Quiet::On);
        assert!(!Path::new("/proc").join(&a_pid).exists());
        assert!(b.refresh_quiet().is_some() && b.quiet() == Quiet::On);
        let b_on_epoch = b.quiet.epoch;
        crate::quiet::set_enabled(&dir, false).unwrap();
        let a_off = reply();
        assert!(a_off.id == 2 && a_off.quiet_event && a_off.quiet == Quiet::Off);
        assert!(b.refresh_quiet().is_some() && b.quiet() == Quiet::Off);
        let epoch = b.quiet.epoch;
        assert!(epoch > b_on_epoch && a_off.quiet_epoch > a_on.quiet_epoch);
        assert_eq!(b.saved.as_ref().unwrap().revision, 7);
        assert!(!b.paused && !b.recovery && b.active.shared().is_none());
        assert_eq!(fs::read_to_string(&disk).unwrap(), prior);

        let result = b.work(Job(
            2,
            apply(b_shader.clone(), AudioMode::SystemPlayback),
            epoch,
        ));
        let spawned = b_root.join("pid").exists();
        assert!(matches!(store::load(&dir), Err(StoreError::Busy)));
        assert_eq!(fs::read_to_string(&disk).unwrap(), prior);
        release.send(()).unwrap();
        let settled = reply();
        assert!(settled.id == 2 && !settled.quiet_event && settled.quiet == Quiet::Off);
        assert!(settled.playback != Playback::Running && settled.confirmed_apply.is_none());
        let winner = store::load(&dir).unwrap().unwrap();
        assert_eq!(winner.revision, 8);
        assert_eq!(
            winner.profile.legacy_glsl().unwrap().shader_source,
            "A candidate"
        );
        assert_eq!(fs::read_to_string(a_root.join("pid")).unwrap(), a_pid);
        drop(jobs);
        a_worker.join().unwrap();

        assert!(!spawned, "B spawned before A settled: {result:?}");
        let blocked = result.unwrap_err();
        assert!(blocked.starts_with("Another wallpaper transaction"));
        eprintln!(
            "B Library Apply at Quiet-Off epoch {epoch} while A was held: {blocked} No B PID; only A committed revision 8."
        );
        assert!(b.waiting.is_none());
        b.work(Job(3, Action::Retry, epoch)).unwrap();
        assert!(
            !b_root.join("pid").exists(),
            "Retry replayed rejected Apply"
        );
        assert_eq!(store::load(&dir).unwrap(), Some(winner));

        // A new, explicit Apply on the refreshed draft can now start and save.
        assert!(
            b.work(Job(4, apply(b_shader, AudioMode::SystemPlayback), epoch))
                .unwrap()
                .contains("revision 9")
        );
        assert_eq!(
            fs::read_to_string(b_root.join("source")).unwrap(),
            "B candidate"
        );
        let b_pid = fs::read_to_string(b_root.join("pid")).unwrap();
        drop(b);
        assert!(!Path::new("/proc").join(&b_pid).exists());
    });
}

#[test]
fn gate_precedes_apply_validation_and_restore_but_not_draft_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    fs::write(c.dir.join(store::PROFILE_FILENAME), seed("'test-output'")).unwrap();
    let gate = PlaybackGate::acquire(&c.dir).unwrap();
    assert!(c.work(Job(1, Action::LoadDraft, 0)).is_ok());
    assert!(c.work(Job(2, Action::Retry, 0)).is_ok());
    let invalid = || {
        Action::Apply(
            ShaderSource::Library(root.join("missing.glsl")),
            DisplayTarget::Named("-invalid".into()),
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            store::FULL_BRIGHTNESS,
        )
    };
    for action in [
        invalid(),
        Action::Resume,
        Action::Restore,
        Action::LoginRestore,
    ] {
        assert!(
            c.work(Job(3, action, 0))
                .unwrap_err()
                .starts_with("Another wallpaper transaction")
        );
    }
    assert!(c.defer_restore && c.waiting.is_none() && !root.join("pid").exists());
    drop(gate);
    assert_eq!(
        c.work(Job(4, invalid(), 0)).unwrap_err(),
        "Expected one literal output name."
    );
    assert!(
        c.work(Job(5, Action::Resume, 0))
            .unwrap()
            .starts_with("Restored seed")
    );
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    let gate = PlaybackGate::acquire(&c.dir).unwrap();
    assert!(
        c.work(Job(6, Action::Retry, 0))
            .unwrap_err()
            .starts_with("Another wallpaper transaction")
    );
    assert!(Path::new("/proc").join(&pid).exists());
    assert!(c.work(Job(7, Action::Pause, 0)).is_ok());
    assert!(!Path::new("/proc").join(pid).exists());
    drop(gate);
}

#[derive(Clone, Copy)]
enum SaveInterrupt {
    Quiet,
    OutputLost,
    Shutdown,
}

fn interrupted_save(replace: bool, fail_save: bool, interrupt: SaveInterrupt) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let c = quiet_fixture(root);
    let stop = c.stop.clone();
    let dir = c.dir.clone();
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    let saved = seed("'test-output'");
    fs::write(&disk, &saved).unwrap();
    let old = store::load(&dir).unwrap().unwrap();
    let shader = root.join("next.glsl");
    fs::write(&shader, "next source").unwrap();
    let candidate = store::SavedProfile::for_save(
        old.revision + 1,
        ConfirmedProfile {
            engine: store::Engine::PaperToy {
                content: store::PaperToyContent::Glsl {
                    shader_path: shader.to_str().unwrap().into(),
                    shader_source: "next source".into(),
                },
                brightness: if replace {
                    43
                } else {
                    old.profile.legacy_glsl().unwrap().brightness
                },
                audio: match &old.profile.single().unwrap().engine {
                    store::Engine::PaperToy { audio, .. } => audio.clone(),
                    _ => panic!(),
                },
            },
            ..old.profile.single().unwrap().clone()
        }
        .into(),
        Some(&old),
    );
    let timeout = Duration::from_secs(5);

    std::thread::scope(|scope| {
        let (jobs, incoming) = mpsc::channel();
        let (reports, responses) = mpsc::channel();
        let (exited, done) = mpsc::channel();
        let worker = scope.spawn(move || {
            c.run(incoming, |r| {
                let _ = reports.send(r);
            });
            exited.send(()).unwrap();
        });
        let reply = |id| {
            let deadline = Instant::now() + timeout;
            loop {
                let report = responses
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("controller reply");
                assert!(
                    report.confirmed_apply.is_none(),
                    "unexpected confirmation: {}",
                    report.text
                );
                if report.id == id && !report.quiet_event {
                    break report;
                }
            }
        };
        jobs.send(Job(1, Action::Restore, 0)).unwrap();
        let restored = reply(1);
        assert!(restored.playback == Playback::Running && restored.quiet == Quiet::Off);
        let original_pid = fs::read_to_string(root.join("pid")).unwrap();

        let (entered, held) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let _hook = store::test_hooks::before_next_replace(&dir, move || {
            entered.send(()).map_err(io::Error::other)?;
            blocked
                .recv_timeout(Duration::from_secs(15))
                .map_err(io::Error::other)?;
            if fail_save {
                Err(io::Error::other("injected pre-rename failure"))
            } else {
                Ok(())
            }
        });
        jobs.send(Job(
            2,
            Action::Apply(
                ShaderSource::Library(shader.clone()),
                old.profile.single().unwrap().selected_output.clone(),
                old.profile.single().unwrap().render,
                old.profile.legacy_glsl().unwrap().audio,
                old.profile.legacy_glsl().unwrap().recipe,
                old.profile.legacy_glsl().unwrap().audio_controls,
                Default::default(),
                old.profile.single().unwrap().overrides.clone(),
                None,
                candidate.profile.legacy_glsl().unwrap().brightness,
            ),
            restored.quiet_epoch,
        ))
        .unwrap();
        held.recv_timeout(timeout)
            .expect("Apply did not reach pre-rename after SWAPPED or READY");
        let pid = fs::read_to_string(root.join("pid")).unwrap();
        let process = Path::new("/proc").join(&pid);
        assert!(process.exists());
        assert_eq!(pid != original_pid, replace);
        let source = if replace { "source" } else { "apply-source" };
        assert_eq!(fs::read(root.join(source)).unwrap(), b"next source");
        assert_eq!(fs::read(&disk).unwrap(), saved.as_bytes());
        assert!(matches!(store::load(&dir), Err(StoreError::Busy)));

        match interrupt {
            SaveInterrupt::Quiet => crate::quiet::set_enabled(&dir, true).unwrap(),
            SaveInterrupt::OutputLost => {
                // The PID belongs to this test's owned protocol mock.
                assert_eq!(
                    unsafe { libc::kill(pid.parse().unwrap(), libc::SIGUSR1) },
                    0
                );
            }
            SaveInterrupt::Shutdown => stop.store(true, Ordering::Release),
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while process.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !process.exists(),
            "renderer still alive while the profile write is held"
        );

        if matches!(interrupt, SaveInterrupt::Shutdown) {
            done.recv_timeout(timeout)
                .expect("controller waited on the held writer at shutdown");
            worker.join().unwrap();
            assert_eq!(fs::read(&disk).unwrap(), saved.as_bytes());
            assert!(matches!(store::load(&dir), Err(StoreError::Busy)));
            assert!(
                matches!(
                    PlaybackGate::acquire(&dir),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock
                ),
                "Quit released the playback gate before the writer settled"
            );
            release.send(()).unwrap();
            let deadline = Instant::now() + timeout;
            let _gate = loop {
                match PlaybackGate::acquire(&dir) {
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                    {
                        std::thread::sleep(SAVE_POLL)
                    }
                    settled => break settled.unwrap(),
                }
            };
            assert_eq!(store::load(&dir).unwrap(), Some(candidate));
            assert!(!root.join("finalized").exists());
            eprintln!(
                "Controller exited and child was reaped before writer release; gate stayed busy until the revision-8 save settled."
            );
            let detached_intent = recovery::read(_gate.directory()).unwrap().unwrap();
            drop(_gate);
            let mut fresh = quiet_fixture(root);
            assert!(
                fresh
                    .work(Job(1, Action::Resume, 0))
                    .unwrap()
                    .starts_with("Restored next")
            );
            let gate = PlaybackGate::acquire(&dir).unwrap();
            assert_eq!(
                recovery::read(gate.directory()).unwrap(),
                Some(detached_intent)
            );
            return;
        }

        if matches!(interrupt, SaveInterrupt::Quiet) {
            let on = responses
                .recv_timeout(timeout)
                .expect("Quiet On notification before release");
            assert!(
                on.quiet_event
                    && on.quiet == Quiet::On
                    && on.playback == Playback::Paused
                    && !on.retry
            );
            crate::quiet::set_enabled(&dir, false).unwrap();
            let off = responses
                .recv_timeout(timeout)
                .expect("Quiet Off notification before release");
            assert!(off.quiet_event && off.quiet == Quiet::Off && off.quiet_epoch > on.quiet_epoch);
            jobs.send(Job(3, Action::Retry, restored.quiet_epoch))
                .unwrap();
            jobs.send(Job(
                4,
                Action::Apply(
                    ShaderSource::Library(shader.clone()),
                    old.profile.single().unwrap().selected_output.clone(),
                    old.profile.single().unwrap().render,
                    old.profile.legacy_glsl().unwrap().audio,
                    old.profile.legacy_glsl().unwrap().recipe,
                    old.profile.legacy_glsl().unwrap().audio_controls,
                    Default::default(),
                    old.profile.single().unwrap().overrides.clone(),
                    None,
                    candidate.profile.legacy_glsl().unwrap().brightness,
                ),
                restored.quiet_epoch,
            ))
            .unwrap();
            assert!(
                matches!(
                    responses.recv_timeout(QUIET_POLL * 2),
                    Err(RecvTimeoutError::Timeout)
                ),
                "queued playback bypassed the unsettled write"
            );
        }
        assert_eq!(
            fs::read_to_string(root.join("pid")).unwrap(),
            pid,
            "interruption restarted playback"
        );
        assert_eq!(fs::read(&disk).unwrap(), saved.as_bytes());
        assert!(!root.join("finalized").exists());
        release.send(()).unwrap();
        let settled = reply(2);
        assert!(
            settled.quiet == Quiet::Off
                && settled.playback != Playback::Running
                && !process.exists()
        );
        if matches!(interrupt, SaveInterrupt::Quiet) {
            assert!(
                settled.quiet_epoch > restored.quiet_epoch && settled.playback == Playback::Paused
            );
            assert!(reply(3).text.starts_with("Quiet mode changed"));
            assert!(reply(4).text.starts_with("Quiet mode changed"));
        } else {
            assert!(settled.retry && settled.text.contains("Waiting for display"));
        }
        assert_eq!(
            fs::read_to_string(root.join("pid")).unwrap(),
            pid,
            "settlement restarted playback"
        );
        assert!(
            !root.join("finalized").exists(),
            "superseded trial finalized"
        );
        let visible = store::load(&dir).unwrap().unwrap();
        let after = fs::read(&disk).unwrap();
        if fail_save {
            assert_eq!(visible, old);
            assert!(settled.text.contains("injected pre-rename failure"));
            assert_eq!(after, saved.as_bytes());
        } else {
            assert!(settled.text.starts_with("Saved; playback unconfirmed."));
            assert_eq!(visible, candidate, "unexpected late save contents");
        }
        assert!(
            !root.join("rolled-back").exists(),
            "superseded trial received ROLLBACK"
        );

        // Explicit recovery reads the settled record; removing the source path
        // rules out reopening the draft. Resume must not write another revision.
        fs::remove_file(&shader).unwrap();
        let recover = if matches!(interrupt, SaveInterrupt::Quiet) {
            Action::Resume
        } else {
            Action::Retry
        };
        jobs.send(Job(5, recover, settled.quiet_epoch)).unwrap();
        assert!(reply(5).playback == Playback::Running);
        let resumed_pid = fs::read_to_string(root.join("pid")).unwrap();
        assert_ne!(resumed_pid, pid);
        assert_eq!(
            fs::read(root.join("source")).unwrap(),
            visible
                .profile
                .legacy_glsl()
                .unwrap()
                .shader_source
                .as_bytes()
        );
        assert_eq!(fs::read(&disk).unwrap(), after);
        drop(jobs);
        worker.join().unwrap();
        assert!(!Path::new("/proc").join(resumed_pid).exists());
    });
}

#[test]
fn missing_finalize_reply_leaves_one_save_and_requires_explicit_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let disk = c.dir.join(store::PROFILE_FILENAME);
    fs::write(&disk, seed("'test-output'")).unwrap();
    c.work(Job(1, Action::Restore, 0)).unwrap();
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    fs::write(root.join("lose-finalize-reply"), "").unwrap();
    let shader = root.join("next.glsl");
    fs::write(&shader, "next source").unwrap();
    let err = c
        .work(Job(
            2,
            Action::Apply(
                ShaderSource::Library(shader.clone()),
                DisplayTarget::Named("test-output".into()),
                Default::default(),
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                Default::default(),
                None,
                store::FULL_BRIGHTNESS,
            ),
            0,
        ))
        .unwrap_err();
    assert!(err.starts_with("Saved; playback unconfirmed."));
    assert!(root.join("finalized").exists() && !root.join("rolled-back").exists());
    assert!(c.retry && c.confirmed_apply.is_none() && c.active.shared().is_none());
    assert!(!Path::new("/proc").join(pid).exists());
    let saved = store::load(&c.dir).unwrap().unwrap();
    assert_eq!(saved.revision, 8);
    assert_eq!(
        saved.profile.legacy_glsl().unwrap().shader_source,
        "next source"
    );
    let bytes = fs::read(&disk).unwrap();
    fs::remove_file(shader).unwrap();
    assert!(
        c.work(Job(3, Action::Retry, 0))
            .unwrap()
            .starts_with("Restored next")
    );
    assert_eq!(
        fs::read_to_string(root.join("source")).unwrap(),
        "next source"
    );
    assert_eq!(fs::read(&disk).unwrap(), bytes);
}

#[test]
fn uncertain_save_does_not_adopt_an_unrelated_record_at_the_candidate_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let disk = c.dir.join(store::PROFILE_FILENAME);
    let original = seed("'test-output'");
    fs::write(&disk, &original).unwrap();
    c.work(Job(1, Action::Restore, 0)).unwrap();
    let expected = c.saved.clone();
    let profile = with_source(
        expected.as_ref().unwrap().profile.single().unwrap(),
        "candidate",
    );
    let gate = PlaybackGate::acquire(&c.dir).unwrap();
    let intent = Intent::new(expected.as_ref(), &profile).unwrap();
    intent.publish(gate.directory()).unwrap();
    drop(gate);
    let quiet = c.work(Job(2, Action::SetQuiet(true), 0)).unwrap();
    c.work(Job(3, Action::SetQuiet(false), 1)).unwrap();
    let epoch = c.quiet.epoch;
    assert!(c.paused && epoch == 2);
    let witness = c.dir.join(recovery::NAME.to_str().unwrap());
    let intent_bytes = fs::read(&witness).unwrap();
    let mut peer = quiet_fixture(root);
    peer.work(Job(1, Action::LoadDraft, 0)).unwrap();
    let third = original.replace("revision = 7", "revision = 8")
        + "brightness = 42\naudio = 'system-playback'\n";
    fs::write(&disk, &third).unwrap();
    let notice = c.reconcile_stopped_save(
        &Candidate {
            profile,
            independent: None,
            expected: expected.clone(),
            restore: false,
            initialize_draft: false,
            apply_id: Some(2),
            scene: false,
        },
        SaveSettlement {
            result: Ok(Err(StoreError::DurabilityUncertain(io::Error::other(
                "injected directory sync failure",
            )))),
            revoked: Some(quiet),
        },
    );
    assert!(notice.contains("could not be reconciled"));
    assert!(c.recovery && c.active.shared().is_none());
    assert_eq!(c.saved, expected);
    let pid = fs::read(root.join("pid")).unwrap();
    assert!(c.work(Job(4, Action::Resume, epoch)).is_err());
    let reinspection = c.work(Job(5, Action::Retry, epoch)).unwrap_err();
    assert!(reinspection.contains("neither the previous record nor the attempted save"));
    assert!(c.work(Job(6, Action::Resume, epoch)).is_err());
    assert!(c.active.shared().is_none() && c.recovery);

    // A cached, explicitly selected Library shader cannot replace the
    // unresolved witness or start an audio-enabled trial on this profile.
    let library = root.join("deliberate.glsl");
    fs::write(&library, "explicit input").unwrap();
    let apply = Action::Apply(
        ShaderSource::Library(library),
        DisplayTarget::Named("test-output".into()),
        Default::default(),
        AudioMode::SystemPlayback,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        100,
    );
    assert!(
        peer.work(Job(2, apply, 0))
            .unwrap_err()
            .contains("neither the previous record")
    );
    let mut fresh = quiet_fixture(root);
    for (id, action) in [
        Action::Resume,
        Action::LoadDraft,
        Action::Retry,
        Action::Resume,
    ]
    .into_iter()
    .enumerate()
    {
        assert!(fresh.work(Job(id as u64 + 1, action, 0)).is_err());
    }
    assert!(peer.active.shared().is_none() && fresh.active.shared().is_none());
    assert_eq!(fs::read(root.join("pid")).unwrap(), pid);
    assert_eq!(fs::read_to_string(&disk).unwrap(), third);
    assert_eq!(fs::read(&witness).unwrap(), intent_bytes);
    eprintln!(
        "Same-revision third record requests capture; original Retry/Resume and fresh/cached peers refused it without a new PID; witness unchanged."
    );

    fs::write(&disk, "version = [\n").unwrap();
    assert!(fresh.work(Job(6, Action::Retry, 0)).is_err());
    assert_eq!(fs::read(root.join("pid")).unwrap(), pid);
    assert_eq!(fs::read(&witness).unwrap(), intent_bytes);

    // Reinspection may admit a proven match, but does not consume the witness.
    fs::write(&disk, &original).unwrap();
    assert!(fresh.work(Job(7, Action::Retry, 0)).is_ok());
    assert!(
        fresh
            .work(Job(8, Action::Resume, 0))
            .unwrap()
            .starts_with("Restored seed")
    );
    assert!(
        fs::read_to_string(root.join("argv"))
            .unwrap()
            .starts_with("--no-audio\n")
    );
    assert_eq!(fs::read(&witness).unwrap(), intent_bytes);

    // An ordinary new Apply is allowed only after the proven prior is back.
    let apply = Action::Apply(
        ShaderSource::Library(root.join("deliberate.glsl")),
        DisplayTarget::Named("test-output".into()),
        Default::default(),
        AudioMode::Off,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        100,
    );
    assert!(fresh.work(Job(9, apply, 0)).unwrap().contains("revision 8"));
    assert_eq!(
        store::load(&fresh.dir)
            .unwrap()
            .unwrap()
            .profile
            .legacy_glsl()
            .unwrap()
            .shader_source,
        "explicit input"
    );
    assert!(!witness.exists());
}

#[test]
fn failed_resume_retry_only_reinspects_the_repaired_audio_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let disk = c.dir.join(store::PROFILE_FILENAME);
    let known = seed("'test-output'") + "audio = 'system-playback'\n";
    fs::write(&disk, &known).unwrap();
    let prior = store::load(&c.dir).unwrap().unwrap();
    let candidate = with_source(prior.profile.single().unwrap(), "candidate");
    let gate = PlaybackGate::acquire(&c.dir).unwrap();
    Intent::new(Some(&prior), &candidate)
        .unwrap()
        .publish(gate.directory())
        .unwrap();
    drop(gate);
    let witness = c.dir.join(recovery::NAME.to_str().unwrap());
    let intent_bytes = fs::read(&witness).unwrap();
    fs::write(
        &disk,
        known.replace("shader_source = 'seed'", "shader_source = 'third'"),
    )
    .unwrap();

    // No LoadDraft or earlier recovery flag: the first Resume discovers the conflict.
    assert!(
        c.work(Job(1, Action::Resume, 0))
            .unwrap_err()
            .contains("Inspect")
    );
    assert!(!root.join("pid").exists());
    fs::write(&disk, &known).unwrap();
    let result = c.work(Job(2, Action::Retry, 0));
    assert!(
        !root.join("pid").exists(),
        "reinspection Retry spawned: {result:?}"
    );
    assert!(result.is_ok());
    assert_eq!(fs::read(&witness).unwrap(), intent_bytes);
    assert_eq!(fs::read_to_string(&disk).unwrap(), known);

    assert!(
        c.work(Job(3, Action::Resume, 0))
            .unwrap()
            .starts_with("Restored seed")
    );
    assert!(
        fs::read_to_string(root.join("argv"))
            .unwrap()
            .starts_with("--audio-reactive\n")
    );
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    drop(c);
    assert!(!Path::new("/proc").join(pid).exists());
}

#[test]
fn witness_conflict_reaps_own_audio_renderer_on_restore_and_apply() {
    for source in ["resume", "library", "confirmed"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = quiet_fixture(root);
        private_dir(&c.dir).unwrap();
        let disk = c.dir.join(store::PROFILE_FILENAME);
        let known = seed("'test-output'") + "audio = 'system-playback'\n";
        fs::write(&disk, &known).unwrap();
        c.work(Job(1, Action::Resume, 0)).unwrap();
        let pid = fs::read_to_string(root.join("pid")).unwrap();
        assert!(Path::new("/proc").join(&pid).exists());
        assert!(
            fs::read_to_string(root.join("argv"))
                .unwrap()
                .starts_with("--audio-reactive\n")
        );
        let prior = store::load(&c.dir).unwrap().unwrap();
        let candidate = with_source(prior.profile.single().unwrap(), "candidate");
        let gate = PlaybackGate::acquire(&c.dir).unwrap();
        Intent::new(Some(&prior), &candidate)
            .unwrap()
            .publish(gate.directory())
            .unwrap();
        drop(gate);
        let witness = c.dir.join(recovery::NAME.to_str().unwrap());
        let intent_bytes = fs::read(&witness).unwrap();
        let third = known.replace("shader_source = 'seed'", "shader_source = 'third'");
        fs::write(&disk, &third).unwrap();
        let action = if source == "resume" {
            Action::Resume
        } else {
            let lib = root.join("new.glsl");
            fs::write(&lib, "new candidate").unwrap();
            Action::Apply(
                if source == "library" {
                    ShaderSource::Library(lib)
                } else {
                    ShaderSource::Confirmed
                },
                DisplayTarget::Named("test-output".into()),
                Default::default(),
                AudioMode::SystemPlayback,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                Default::default(),
                None,
                100,
            )
        };
        let result = c.work(Job(2, action, 0)).unwrap_err();
        assert!(result.contains("neither the previous record"));
        assert!(
            !Path::new("/proc").join(&pid).exists(),
            "witness conflict left own audio renderer alive ({source})"
        );
        assert!(c.active.shared().is_none() && c.waiting.is_none());
        assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
        assert_eq!(fs::read_to_string(&disk).unwrap(), third);
        assert_eq!(fs::read(&witness).unwrap(), intent_bytes);
    }
}

#[test]
fn witness_conflict_discards_a_parked_apply_before_reinspection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let disk = c.dir.join(store::PROFILE_FILENAME);
    let known = seed("'test-output'");
    fs::write(&disk, &known).unwrap();
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    let shader = root.join("waiting.glsl");
    fs::write(&shader, "pending").unwrap();
    fs::write(root.join("absent"), "").unwrap();
    let apply = Action::Apply(
        ShaderSource::Library(shader),
        DisplayTarget::Named("test-output".into()),
        Default::default(),
        AudioMode::SystemPlayback,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        100,
    );
    c.work(Job(2, apply, 0)).unwrap();
    assert!(c.waiting.is_some());
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    assert!(!Path::new("/proc").join(&pid).exists());
    fs::remove_file(root.join("absent")).unwrap();

    let prior = c.saved.as_ref().unwrap();
    let candidate = with_source(prior.profile.single().unwrap(), "other attempt");
    let gate = PlaybackGate::acquire(&c.dir).unwrap();
    Intent::new(Some(prior), &candidate)
        .unwrap()
        .publish(gate.directory())
        .unwrap();
    drop(gate);
    let witness = c.dir.join(recovery::NAME.to_str().unwrap());
    let intent_bytes = fs::read(&witness).unwrap();
    fs::write(
        &disk,
        known.replace("shader_source = 'seed'", "shader_source = 'third'"),
    )
    .unwrap();
    assert!(
        c.work(Job(3, Action::Retry, 0))
            .unwrap_err()
            .contains("neither the previous record")
    );
    assert!(c.waiting.is_none());
    fs::write(&disk, &known).unwrap();
    c.work(Job(4, Action::Retry, 0)).unwrap();
    assert!(c.active.shared().is_none());
    assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    assert_eq!(fs::read_to_string(disk).unwrap(), known);
    assert_eq!(fs::read(witness).unwrap(), intent_bytes);
}

#[test]
fn ordinary_busy_read_without_a_witness_keeps_the_owned_renderer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let known = seed("'test-output'") + "audio = 'system-playback'\n";
    let disk = c.dir.join(store::PROFILE_FILENAME);
    fs::write(&disk, &known).unwrap();
    c.work(Job(1, Action::Resume, 0)).unwrap();
    let pid = fs::read_to_string(root.join("pid")).unwrap();
    let dir = File::open(&c.dir).unwrap();
    dir.try_lock().unwrap();
    assert!(
        c.work(Job(2, Action::Resume, 0))
            .unwrap_err()
            .contains("busy")
    );
    assert!(Path::new("/proc").join(&pid).exists());
    dir.unlock().unwrap();
    assert!(
        c.work(Job(3, Action::Retry, 0))
            .unwrap()
            .contains("unchanged")
    );
    assert!(Path::new("/proc").join(&pid).exists());
    assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid);
    assert_eq!(fs::read_to_string(disk).unwrap(), known);
    assert!(!c.dir.join(recovery::NAME.to_str().unwrap()).exists());
}

#[test]
fn unreadable_recovery_witness_fails_closed_before_restore_or_apply() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let bytes = seed("'test-output'");
    let disk = c.dir.join(store::PROFILE_FILENAME);
    fs::write(&disk, &bytes).unwrap();
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    let witness = c.dir.join(recovery::NAME.to_str().unwrap());
    let keep = root.join("keep");
    fs::write(&keep, "untouched").unwrap();
    symlink(&keep, &witness).unwrap();
    let shader = root.join("explicit.glsl");
    fs::write(&shader, "candidate").unwrap();
    let apply = Action::Apply(
        ShaderSource::Library(shader),
        DisplayTarget::Named("test-output".into()),
        Default::default(),
        AudioMode::SystemPlayback,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        100,
    );
    assert!(
        c.work(Job(2, apply, 0))
            .unwrap_err()
            .contains("record is invalid")
    );
    assert!(c.work(Job(3, Action::Retry, 0)).is_err());
    assert_eq!(fs::read_to_string(&keep).unwrap(), "untouched");
    assert_eq!(fs::read_link(&witness).unwrap(), keep);

    fs::remove_file(&witness).unwrap();
    fs::write(&witness, [0; 73]).unwrap();
    fs::set_permissions(&witness, fs::Permissions::from_mode(0o600)).unwrap();
    let mut fresh = quiet_fixture(root);
    assert!(
        fresh
            .work(Job(1, Action::Resume, 0))
            .unwrap_err()
            .contains("record is invalid")
    );
    assert!(!root.join("pid").exists());
    assert_eq!(fs::read_to_string(disk).unwrap(), bytes);
    assert_eq!(fs::read(witness).unwrap(), [0; 73]);
}

#[test]
fn killed_writer_leaves_exact_lineage_before_and_after_profile_replace() {
    const ENV: &str = "RUNEPAPER_RECOVERY_CRASH_CHILD";
    const PHASE: &str = "RUNEPAPER_RECOVERY_CRASH_AFTER_RENAME";
    const TEST: &str =
        "controller::tests::killed_writer_leaves_exact_lineage_before_and_after_profile_replace";
    if let Some(root) = std::env::var_os(ENV).map(PathBuf::from) {
        let dir = root.join("config");
        let expected = store::load(&dir).unwrap().unwrap();
        let c = Candidate {
            profile: with_source(expected.profile.single().unwrap(), "crash candidate\r\n"),
            independent: None,
            expected: Some(expected),
            restore: false,
            initialize_draft: false,
            apply_id: None,
            scene: false,
        };
        let gate = PlaybackGate::acquire(&dir).unwrap();
        let intent = Intent::new(c.expected.as_ref(), &c.profile).unwrap();
        let ready = root.join("writer-ready");
        let after = std::env::var_os(PHASE).is_some();
        let hold = |ready: PathBuf| -> ! {
            fs::write(ready, "held").unwrap();
            std::thread::sleep(Duration::from_secs(20));
            panic!("crash fixture never received SIGKILL");
        };
        let _hook = (!after).then(|| {
            let ready = ready.clone();
            store::test_hooks::before_next_replace(&dir, move || hold(ready))
        });
        assert_eq!(save_attempt(&dir, &gate, &c, intent).unwrap(), 8);
        hold(ready);
    }

    struct KillChild(std::process::Child);
    impl Drop for KillChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    for after in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut fresh = quiet_fixture(root);
        let dir = fresh.dir.clone();
        private_dir(&dir).unwrap();
        let disk = dir.join(store::PROFILE_FILENAME);
        let original = seed("'test-output'");
        fs::write(&disk, &original).unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", TEST])
            .env(ENV, root)
            .env_remove(PHASE);
        if after {
            command.env(PHASE, "1");
        }
        let mut child = KillChild(command.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("writer-ready").exists() {
            assert!(child.0.try_wait().unwrap().is_none());
            assert!(Instant::now() < deadline, "writer barrier not reached");
            std::thread::sleep(SAVE_POLL);
        }
        assert!(
            matches!(PlaybackGate::acquire(&dir), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        );
        if after {
            assert_eq!(store::load(&dir).unwrap().unwrap().revision, 8);
        } else {
            assert!(matches!(store::load(&dir), Err(StoreError::Busy)));
            assert_eq!(fs::read_to_string(&disk).unwrap(), original);
        }
        let witness = dir.join(recovery::NAME.to_str().unwrap());
        let before = fs::read(&witness).unwrap();
        assert_eq!(before.len(), 73);
        child.0.kill().unwrap();
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&child.0.wait().unwrap()),
            Some(libc::SIGKILL)
        );
        assert_eq!(fs::read(&witness).unwrap(), before);

        let bytes = fs::read(&disk).unwrap();
        let foreign = original.replace(
            "revision = 7",
            if after {
                "revision = 8"
            } else {
                "revision = 7"
            },
        ) + "audio = 'system-playback'\n";
        fs::write(&disk, foreign).unwrap();
        assert!(fresh.work(Job(1, Action::LoadDraft, 0)).is_err());
        assert!(fresh.work(Job(2, Action::Resume, 0)).is_err());
        assert!(!root.join("pid").exists());
        assert_eq!(fs::read(&witness).unwrap(), before);
        fs::write(&disk, &bytes).unwrap();
        fresh.work(Job(3, Action::Retry, 0)).unwrap();
        let restored = fresh.work(Job(4, Action::Resume, 0)).unwrap();
        assert!(restored.starts_with("Restored seed"));
        let source = if after { "crash candidate\r\n" } else { "seed" };
        assert_eq!(fs::read_to_string(root.join("source")).unwrap(), source);
        assert_eq!(fs::read(&witness).unwrap(), before);
        assert_eq!(fs::read(&disk).unwrap(), bytes);
        eprintln!(
            "SIGKILL {} rename: fresh controller admitted only the exact {} record; witness retained.",
            if after { "after" } else { "before" },
            if after { "candidate" } else { "prior" }
        );
    }
}

#[test]
fn save_attempt_never_reaches_the_store_if_the_witness_cannot_be_published() {
    let tmp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let dir = tmp.path();
    let profile_file = dir.join(store::PROFILE_FILENAME);
    let bytes = seed("'test-output'");
    fs::write(&profile_file, &bytes).unwrap();
    let prior = store::load(dir).unwrap().unwrap();
    let c = Candidate {
        profile: with_source(prior.profile.single().unwrap(), "candidate"),
        independent: None,
        expected: Some(prior),
        restore: false,
        initialize_draft: false,
        apply_id: None,
        scene: false,
    };
    let gate = PlaybackGate::acquire(dir).unwrap();
    let intent = Intent::new(c.expected.as_ref(), &c.profile).unwrap();
    let witness = dir.join(recovery::NAME.to_str().unwrap());
    fs::create_dir(&witness).unwrap();
    let _hook = store::test_hooks::before_next_replace(dir, || {
        panic!("store called before recovery record was durable")
    });
    assert!(
        save_attempt(dir, &gate, &c, intent)
            .unwrap_err()
            .to_string()
            .contains("Could not persist playback recovery record")
    );
    assert_eq!(fs::read_to_string(profile_file).unwrap(), bytes);
    assert!(witness.is_dir());
}

#[test]
fn screensaver_is_explicit_and_does_not_change_wallpaper_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("renderer");
    fs::write(&bin, include_str!("mock_renderer.py")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.join("custom-profile");
    let snapshot = dir.join(SCREENSAVER_FILENAME);
    let disk = dir.join(store::PROFILE_FILENAME);
    let source = root.join("Library.glsl");
    let selected = b"// from the library \xc3\xa9\r\nvoid mainImage() {}";
    fs::write(&source, selected).unwrap();
    let mut c = Controller::new(bin, root.into(), dir.clone(), Default::default());

    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    c.work(Job(2, Action::Retry, 0)).unwrap();
    assert!(!dir.exists());
    let save = || Action::UseAsScreensaver(source.clone());
    assert!(c.work(Job(3, save(), 0)).unwrap().contains("Saved Library"));
    assert_eq!(fs::read(&snapshot).unwrap(), selected);
    assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(snapshot.metadata().unwrap().mode() & 0o777, 0o600);
    assert!(!disk.exists() && !root.join("argv").exists());
    assert!(c.defer_restore && c.saved.is_none() && c.active.shared().is_none());

    let saved = seed("'new-output'") + "audio = 'system-playback'\nrecipe = 'soft-glow'\n";
    fs::write(&disk, &saved).unwrap();
    c.work(Job(4, Action::Restore, 0)).unwrap();
    let renderer_pid = fs::read(root.join("pid")).unwrap();
    let argv = fs::read(root.join("argv")).unwrap();
    assert_eq!(fs::read(&snapshot).unwrap(), selected);
    let mut old = File::open(&snapshot).unwrap();
    let replacement = b"// replacement\n";
    fs::write(&source, replacement).unwrap();
    c.work(Job(5, save(), 0)).unwrap();
    let mut old_bytes = Vec::new();
    old.read_to_end(&mut old_bytes).unwrap();
    assert_eq!(
        old_bytes, selected,
        "reader on the old inode must see old bytes"
    );
    assert_eq!(fs::read(&snapshot).unwrap(), replacement);
    assert_ne!(
        old.metadata().unwrap().ino(),
        snapshot.metadata().unwrap().ino()
    );
    assert_eq!(c.saved.as_ref().map(|s| s.revision), Some(7));
    assert_eq!(fs::read(root.join("pid")).unwrap(), renderer_pid);
    assert!(!root.join("apply-source").exists());
    assert_eq!(paper(&c).audio, AudioMode::SystemPlayback);
    assert_eq!(paper(&c).recipe, AudioRecipe::SoftGlow);
    assert_eq!(fs::read(&disk).unwrap(), saved.as_bytes());
    assert_eq!(fs::read(root.join("argv")).unwrap(), argv);
}

#[test]
fn screensaver_rejects_bad_sources_and_unsafe_destinations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("profile");
    let source = root.join("Library.glsl");
    let snapshot = dir.join(SCREENSAVER_FILENAME);
    fs::write(&source, "old source").unwrap();
    save_screensaver(&dir, &source).unwrap();
    let old_inode = snapshot.metadata().unwrap().ino();

    for bytes in [
        vec![],
        vec![0],
        vec![255],
        vec![b'x'; store::MAX_SHADER_SOURCE_BYTES + 1],
    ] {
        fs::write(&source, bytes).unwrap();
        assert!(
            save_screensaver(&dir, &source)
                .unwrap_err()
                .contains("Cannot read Library file")
        );
    }
    fs::remove_file(&source).unwrap();
    assert!(save_screensaver(&dir, &source).is_err());
    symlink(&snapshot, &source).unwrap();
    assert!(save_screensaver(&dir, &source).is_err());
    fs::remove_file(&source).unwrap();
    fs::write(&source, "new source").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        save_screensaver(&dir, &source)
            .unwrap_err()
            .contains("private user-owned directory")
    );
    assert_eq!(fs::read(&snapshot).unwrap(), b"old source");
    assert_eq!(snapshot.metadata().unwrap().ino(), old_inode);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = root.join("profile-alias");
    symlink(&dir, &alias).unwrap();
    assert!(save_screensaver(&alias, &source).is_err());
    let target = root.join("unrelated.glsl");
    fs::rename(&snapshot, &target).unwrap();
    symlink(&target, &snapshot).unwrap();
    assert!(
        save_screensaver(&dir, &source)
            .unwrap_err()
            .contains("not a regular file")
    );
    assert_eq!(fs::read_link(&snapshot).unwrap(), target);
    assert_eq!(fs::read(&target).unwrap(), b"old source");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::remove_file(&snapshot).unwrap();
    save_screensaver(&dir, &source).unwrap();
    assert_eq!(fs::read(&snapshot).unwrap(), b"new source");
}

#[test]
fn screensaver_report_does_not_retag_later_renderer_loss() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("renderer");
    fs::write(&bin, include_str!("mock_renderer.py")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.join("config");
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    let launcher = seed("'test-output'") + "audio = 'system-playback'\nrecipe = 'soft-glow'\n";
    fs::write(&disk, &launcher).unwrap();
    let preferences = dir.join("render-preferences.toml");
    fs::write(&preferences, "# keep these preferences\n").unwrap();
    let shader = root.join("Screen.glsl");
    fs::write(&shader, "// screensaver").unwrap();
    let controller = Controller::new(bin, root.into(), dir.clone(), Default::default());
    let (jobs, incoming) = mpsc::channel();
    let (reports, responses) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        controller.run(incoming, |r| {
            let _ = reports.send(r);
        })
    });
    let report = || responses.recv_timeout(Duration::from_secs(5)).unwrap();
    jobs.send(Job(1, Action::Restore, 0)).unwrap();
    assert!(report().playback == Playback::Running);
    jobs.send(Job(2, Action::UseAsScreensaver(shader), 0))
        .unwrap();
    let saved = report();
    assert!(saved.screensaver && saved.text.contains("Saved Screen"));

    let pid_text = fs::read_to_string(root.join("pid")).unwrap();
    let args = fs::read_to_string(root.join("argv")).unwrap();
    assert!(args.lines().any(|arg| arg == "--audio-reactive"));
    let snapshot = dir.join(SCREENSAVER_FILENAME);
    let inode = snapshot.metadata().unwrap().ino();
    for (id, enabled, state) in [
        (3, false, ScreensaverState::Disabled),
        (4, true, ScreensaverState::Enabled),
    ] {
        jobs.send(Job(id, Action::SetScreensaverEnabled(enabled), 0))
            .unwrap();
        let result = report();
        assert!(result.screensaver && result.text.is_empty());
        assert_eq!(result.screensaver_enabled, Some(state));
        assert_eq!(fs::read_to_string(root.join("pid")).unwrap(), pid_text);
        assert!(Path::new("/proc").join(&pid_text).exists());
        assert_eq!(fs::read_to_string(root.join("argv")).unwrap(), args);
        assert_eq!(fs::read_to_string(&disk).unwrap(), launcher);
        assert_eq!(
            fs::read_to_string(&preferences).unwrap(),
            "# keep these preferences\n"
        );
        assert_eq!(fs::read(&snapshot).unwrap(), b"// screensaver");
        assert_eq!(snapshot.metadata().unwrap().ino(), inode);
    }

    let pid = pid_text.parse().unwrap();
    // SAFETY: the fixture wrote its own child PID and the worker still owns it.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let loss = report();
    assert!(!loss.screensaver && loss.retry && loss.id == 1);
    assert!(loss.text.starts_with("Renderer stopped:"), "{}", loss.text);
    drop(jobs);
    worker.join().unwrap();
}

#[test]
fn screensaver_state_restarts_and_external_changes_publish_only_state() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let c = quiet_fixture(root);
    let dir = c.dir.clone();
    assert_eq!(c.screensaver_enabled(), ScreensaverState::Enabled);
    assert!(!dir.exists());
    let (jobs, incoming) = mpsc::channel();
    let (reports, responses) = mpsc::channel();
    let worker = std::thread::spawn(move || c.run(incoming, |r| reports.send(r).unwrap()));
    let report = || responses.recv_timeout(Duration::from_secs(5)).unwrap();
    jobs.send(Job(1, Action::SetScreensaverEnabled(false), 0))
        .unwrap();
    assert_eq!(
        report().screensaver_enabled,
        Some(ScreensaverState::Disabled)
    );
    drop(jobs);
    worker.join().unwrap();

    let c = quiet_fixture(root);
    assert_eq!(c.screensaver_enabled(), ScreensaverState::Disabled);
    let (jobs, incoming) = mpsc::channel();
    let (reports, responses) = mpsc::channel();
    let worker = std::thread::spawn(move || c.run(incoming, |r| reports.send(r).unwrap()));
    let external = |state| {
        let r = responses.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(r.screensaver_enabled, Some(state));
        assert!(!r.screensaver && !r.quiet_event && r.text.is_empty());
    };
    let marker = dir.join(screensaver::ENABLED_FILENAME);
    fs::write(&marker, b"bad\n").unwrap();
    external(ScreensaverState::Unavailable);
    jobs.send(Job(2, Action::SetScreensaverEnabled(false), 0))
        .unwrap();
    let failed = responses.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(failed.screensaver && failed.text.contains("invalid screensaver state"));
    assert_eq!(
        failed.screensaver_enabled,
        Some(ScreensaverState::Unavailable)
    );
    assert_eq!(fs::read(&marker).unwrap(), b"bad\n");
    fs::remove_file(&marker).unwrap();
    external(ScreensaverState::Enabled);
    assert!(matches!(
        responses.recv_timeout(QUIET_POLL * 2),
        Err(RecvTimeoutError::Timeout)
    ));
    drop(jobs);
    worker.join().unwrap();
    assert!(!dir.join(store::PROFILE_FILENAME).exists() && !root.join("pid").exists());
}

#[test]
fn draft_bootstrap_and_retry_do_not_start_or_create_anything_before_apply() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("renderer");
    fs::write(&bin, include_str!("mock_renderer.py")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.join("config");
    let disk = dir.join(store::PROFILE_FILENAME);
    let mut c = Controller::new(bin, root.into(), dir.clone(), Default::default());

    assert_eq!(
        c.work(Job(1, Action::LoadDraft, 0)).unwrap(),
        "Idle. Choose a shader and apply it."
    );
    assert!(!dir.exists());
    assert!(c.saved.is_none() && c.active.shared().is_none());

    private_dir(&dir).unwrap();
    let corrupt = b"version = [\n";
    fs::write(&disk, corrupt).unwrap();
    assert!(
        c.work(Job(2, Action::Retry, 0))
            .unwrap_err()
            .contains("Recovery needed")
    );
    assert!(c.retry && c.active.shared().is_none());
    assert_eq!(fs::read(&disk).unwrap(), corrupt);

    let repaired = seed("'new-output'") + "brightness = 27\n";
    fs::write(&disk, &repaired).unwrap();
    assert!(
        c.work(Job(3, Action::Retry, 0))
            .unwrap()
            .contains("Use Apply wallpaper")
    );
    assert!(!c.retry && c.active.shared().is_none() && !root.join("argv").exists());
    assert_eq!(c.saved.as_ref().map(|s| s.revision), Some(7));
    assert_eq!(c.restored_brightness, Some(27));
    assert_eq!(
        c.restored.take().unwrap().0,
        DisplayTarget::Named("new-output".into())
    );
    assert_eq!(fs::read_to_string(&disk).unwrap(), repaired);

    let apply = Action::Apply(
        ShaderSource::Confirmed,
        DisplayTarget::Named("new-output".into()),
        Default::default(),
        AudioMode::Off,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        27,
    );
    assert!(c.work(Job(4, apply, 0)).unwrap().contains("revision 8"));
    assert_eq!(fs::read_to_string(root.join("source")).unwrap(), "seed");
    assert_eq!(
        fs::read_to_string(root.join("argv")).unwrap(),
        "--no-audio\n--output\nnew-output\n--brightness\n27"
    );
    assert!(c.active.shared().is_some());
}

#[test]
fn settings_only_apply_keeps_the_confirmed_source_even_if_the_file_is_gone() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("renderer");
    fs::write(&bin, include_str!("mock_renderer.py")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.join("config");
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    fs::write(&disk, seed("{policy = 'all'}")).unwrap();
    let mut c = Controller::new(bin, root.into(), dir.clone(), Default::default());
    assert!(
        c.work(Job(1, Action::Restore, 0))
            .unwrap()
            .contains("Restored seed")
    );
    assert_eq!(
        c.restored.take().unwrap().6,
        Path::new("/missing/seed.glsl")
    );
    let apply = |brightness| {
        Action::Apply(
            ShaderSource::Confirmed,
            DisplayTarget::All,
            Default::default(),
            AudioMode::Off,
            AudioRecipe::ShaderOnly,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            brightness,
        )
    };
    assert!(
        c.work(Job(2, apply(50), 0))
            .unwrap()
            .contains("Confirmed seed")
    );
    let saved = store::load(&dir).unwrap().unwrap();
    assert_eq!(saved.revision, 8);
    assert_eq!(
        saved.profile.legacy_glsl().unwrap().shader_path,
        "/missing/seed.glsl"
    );
    assert_eq!(saved.profile.legacy_glsl().unwrap().shader_source, "seed");
    assert_eq!(saved.profile.legacy_glsl().unwrap().brightness, 50);
    assert_eq!(fs::read_to_string(root.join("source")).unwrap(), "seed");
    let changed = seed("'new-output'")
        .replace("revision = 7", "revision = 8")
        .replace(
            "shader_source = 'seed'",
            "shader_source = 'external winner'",
        )
        + "brightness = 35\n";
    fs::write(&disk, &changed).unwrap();
    let pid = fs::read(root.join("pid")).unwrap();
    assert!(
        c.work(Job(3, apply(25), 0))
            .unwrap_err()
            .contains("saved wallpaper changed")
    );
    assert!(c.retry);
    assert_eq!(fs::read(root.join("pid")).unwrap(), pid);
    assert_eq!(fs::read_to_string(&disk).unwrap(), changed);

    assert!(
        c.work(Job(4, Action::Retry, 0))
            .unwrap()
            .contains("Restored seed on new-output")
    );
    assert_eq!(fs::read_to_string(&disk).unwrap(), changed);
    assert_eq!(
        fs::read_to_string(root.join("source")).unwrap(),
        "external winner"
    );
    assert_eq!(
        fs::read_to_string(root.join("argv")).unwrap(),
        "--no-audio\n--output\nnew-output\n--brightness\n35"
    );
    assert!(c.work(Job(5, apply(25), 0)).unwrap().contains("revision 9"));
    let saved = store::load(&dir).unwrap().unwrap();
    assert_eq!(
        saved.profile.legacy_glsl().unwrap().shader_source,
        "external winner"
    );
    assert_eq!(saved.profile.legacy_glsl().unwrap().brightness, 25);
}

#[test]
fn restore_waits_for_ready_before_reporting_saved_gain_without_rewriting() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("renderer");
    fs::write(&bin, include_str!("mock_renderer.py")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.join("config");
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    let bytes = seed("{policy = 'all'}")
        + "brightness = 27\n[last_confirmed.render]\nrender_scale_percent = 75\n[last_confirmed.overrides.DP-1]\nrender_scale_percent = 50\n";
    fs::write(&disk, &bytes).unwrap();
    fs::write(root.join("absent"), "").unwrap();
    let mut c = Controller::new(bin, root.into(), dir, Default::default());
    assert!(
        c.work(Job(1, Action::Restore, 0))
            .unwrap()
            .contains("Waiting")
    );
    assert_eq!(c.restored.take().unwrap().0, DisplayTarget::All);
    assert_eq!(c.restored_brightness, None);
    fs::remove_file(root.join("absent")).unwrap();
    assert!(
        c.work(Job(2, Action::Retry, 0))
            .unwrap()
            .contains("Restored")
    );
    assert_eq!(c.restored_brightness, Some(27));
    assert_eq!(
        fs::read_to_string(root.join("argv")).unwrap(),
        "--all-displays\n--render-scale\n0.75\n--render-override\nrender-scale=0.5::DP-1\n--no-audio\n--brightness\n27"
    );
    assert_eq!(fs::read_to_string(disk).unwrap(), bytes);
    assert_eq!(c.saved.as_ref().map(|s| s.revision), Some(7));
}

#[test]
fn parked_apply_retry_checks_the_whole_prior_record_before_launch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let disk = c.dir.join(store::PROFILE_FILENAME);
    let original = seed("'test-output'");
    fs::write(&disk, &original).unwrap();
    let shader = root.join("next.glsl");
    fs::write(&shader, "candidate").unwrap();
    c.work(Job(1, Action::LoadDraft, 0)).unwrap();
    let prior = c.saved.clone();

    fs::write(root.join("absent"), "").unwrap();
    let apply = Action::Apply(
        ShaderSource::Library(shader),
        DisplayTarget::Named("test-output".into()),
        Default::default(),
        AudioMode::Off,
        AudioRecipe::ShaderOnly,
        Default::default(),
        Default::default(),
        Default::default(),
        None,
        store::FULL_BRIGHTNESS,
    );
    assert!(c.work(Job(2, apply, 0)).unwrap().contains("Waiting"));
    assert_eq!(c.waiting.as_ref().unwrap().expected, prior);
    assert_eq!(fs::read_to_string(&disk).unwrap(), original);
    fs::remove_file(root.join("absent")).unwrap();
    let pid = fs::read(root.join("pid")).unwrap();

    let lock = File::open(&c.dir).unwrap();
    let gate = PlaybackGate::acquire(&c.dir).unwrap();
    assert!(
        c.work(Job(3, Action::Retry, 0))
            .unwrap_err()
            .starts_with("Another wallpaper transaction")
    );
    assert_eq!(c.waiting.as_ref().unwrap().expected, prior);
    assert_eq!(fs::read(root.join("pid")).unwrap(), pid);
    drop(gate);
    lock.try_lock().unwrap();
    assert!(
        c.work(Job(3, Action::Retry, 0))
            .unwrap_err()
            .contains("busy")
    );
    assert_eq!(c.waiting.as_ref().unwrap().expected, prior);
    assert_eq!(fs::read(root.join("pid")).unwrap(), pid);
    lock.unlock().unwrap();

    let winner = original + "brightness = 42\n";
    fs::write(&disk, &winner).unwrap();
    assert!(
        c.work(Job(4, Action::Retry, 0))
            .unwrap_err()
            .contains("Pending wallpaper was discarded")
    );
    assert!(c.waiting.is_none() && c.active.shared().is_none() && c.retry);
    assert_eq!(c.saved, prior);
    assert_eq!(
        fs::read(root.join("pid")).unwrap(),
        pid,
        "stale Retry launched a renderer"
    );
    assert_eq!(fs::read_to_string(&disk).unwrap(), winner);

    assert!(
        c.work(Job(5, Action::Retry, 0))
            .unwrap()
            .contains("Restored seed")
    );
    assert_eq!(
        c.saved
            .as_ref()
            .unwrap()
            .profile
            .legacy_glsl()
            .unwrap()
            .brightness,
        42
    );
    assert_eq!(fs::read_to_string(root.join("source")).unwrap(), "seed");
    assert_eq!(fs::read_to_string(&disk).unwrap(), winner);
}

#[test]
fn same_revision_save_conflict_does_not_adopt_the_winner() {
    for brightness in [store::FULL_BRIGHTNESS, 42] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut c = quiet_fixture(root);
        private_dir(&c.dir).unwrap();
        let disk = c.dir.join(store::PROFILE_FILENAME);
        let original = seed("'test-output'");
        fs::write(&disk, &original).unwrap();
        c.work(Job(1, Action::Restore, 0)).unwrap();
        let prior = c.saved.clone();
        let pid = fs::read(root.join("pid")).unwrap();
        let winner = original.replace("shader_source = 'seed'", "shader_source = 'winner'");
        fs::write(&disk, &winner).unwrap();

        let shader = root.join("next.glsl");
        fs::write(&shader, "candidate").unwrap();
        let apply = || {
            Action::Apply(
                ShaderSource::Library(shader.clone()),
                DisplayTarget::Named("test-output".into()),
                Default::default(),
                AudioMode::Off,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                Default::default(),
                None,
                brightness,
            )
        };
        let err = c.work(Job(2, apply(), 0)).unwrap_err();
        assert!(err.contains("profile record changed"));
        if brightness == store::FULL_BRIGHTNESS {
            assert!(err.contains("Previous wallpaper restored") && c.active.shared().is_some());
            assert_eq!(fs::read(root.join("pid")).unwrap(), pid);
        } else {
            assert!(err.contains("Renderer stopped") && c.active.shared().is_none());
            assert_eq!(
                fs::read_to_string(root.join("source")).unwrap(),
                "candidate"
            );
        }
        assert!(c.retry && c.confirmed_apply.is_none());
        assert_eq!(c.saved, prior);
        assert!(
            c.work(Job(3, apply(), 0))
                .unwrap_err()
                .contains("needs recovery")
        );
        assert_eq!(fs::read_to_string(&disk).unwrap(), winner);
    }
}

#[test]
fn single_child_routes_policy_change_then_applies_transactionally() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("renderer");
    fs::write(&bin, include_str!("mock_renderer.py")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = root.join("config");
    private_dir(&dir).unwrap();
    let disk = dir.join(store::PROFILE_FILENAME);
    // This is a real connector name, not the spelling of the policy.
    let legacy = seed("'All Displays'");
    fs::write(&disk, &legacy).unwrap();
    let name = store::load(&dir)
        .unwrap()
        .unwrap()
        .profile
        .single()
        .unwrap()
        .selected_output
        .clone();
    let controller = Controller::new(bin, root.to_owned(), dir.clone(), Default::default());
    let (jobs, incoming) = mpsc::channel();
    let (reports, responses) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        controller.run(incoming, |r| {
            let _ = reports.send(r);
        })
    });
    let report = || responses.recv_timeout(Duration::from_secs(10)).unwrap();
    let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
    jobs.send(Job(1, Action::Restore, 0)).unwrap();
    assert!(report().text.starts_with("Restored seed"));
    assert_eq!(read("argv"), "--no-audio\n--output\nAll Displays");
    assert_eq!(read("source"), "seed");
    let first = read("pid");
    assert_eq!(fs::read_to_string(&disk).unwrap(), legacy);

    // Obtain the public policy value without relying on a magic connector string.
    let policy_file = root.join(store::PROFILE_FILENAME);
    fs::write(policy_file, seed("{ policy = 'all' }")).unwrap();
    let all = store::load(root)
        .expect("All Displays is a supported policy")
        .unwrap()
        .profile
        .single()
        .unwrap()
        .selected_output
        .clone();
    let path = root.join("next.glsl");
    let render = RenderPreferences {
        render_scale_percent: None,
        resolution: Some([320, 240]),
        fps_cap: Some(24),
    };
    let apply = |id, source: &str, target, prefs, audio| {
        fs::write(&path, source).unwrap();
        jobs.send(Job(
            id,
            Action::Apply(
                ShaderSource::Library(path.clone()),
                target,
                prefs,
                audio,
                AudioRecipe::ShaderOnly,
                Default::default(),
                Default::default(),
                Default::default(),
                None,
                store::FULL_BRIGHTNESS,
            ),
            0,
        ))
        .unwrap();
    };
    let wait_gate = |phase: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join(format!("at-{phase}")).exists() {
            assert!(Instant::now() < deadline, "mock never reached {phase}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    // Only the target changes. No save until the replacement's aggregate READY.
    fs::write(root.join("hold-ready"), "").unwrap();
    apply(
        2,
        "all-one",
        all.clone(),
        Default::default(),
        AudioMode::Off,
    );
    wait_gate("ready");
    assert_ne!(first, read("pid"));
    assert_eq!(read("argv"), "--all-displays\n--no-audio");
    assert_eq!(fs::read_to_string(&disk).unwrap(), legacy);
    fs::remove_file(root.join("hold-ready")).unwrap();
    assert_eq!(
        report().text,
        "Confirmed next on All Displays (revision 8)."
    );
    let bytes = fs::read(&disk).unwrap();
    let pid = read("pid");
    fs::write(root.join("hold-swapped"), "").unwrap();
    fs::write(root.join("hold-finalized"), "").unwrap();
    apply(
        3,
        "all-two",
        all.clone(),
        Default::default(),
        AudioMode::Off,
    );
    wait_gate("swapped");
    assert_eq!(read("pid"), pid);
    assert_eq!(read("apply-source"), "all-two");
    assert_eq!(fs::read(&disk).unwrap(), bytes);
    fs::remove_file(root.join("hold-swapped")).unwrap();
    wait_gate("finalized");
    assert_eq!(store::load(&dir).unwrap().unwrap().revision, 9);
    assert!(matches!(PlaybackGate::acquire(&dir), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    fs::remove_file(root.join("hold-finalized")).unwrap();
    assert_eq!(
        report().text,
        "Confirmed next on All Displays (revision 9)."
    );
    assert!(PlaybackGate::acquire(&dir).is_ok());
    let bytes = fs::read(&disk).unwrap();
    apply(4, "reject", all.clone(), Default::default(), AudioMode::Off);
    assert!(report().text.contains("compile error"));
    assert_eq!(read("pid"), pid);
    assert_eq!(fs::read(&disk).unwrap(), bytes);

    // Running loss discards the trial. Retry restores the disk decision, not 'lose'.
    apply(5, "lose", all.clone(), Default::default(), AudioMode::Off);
    let waiting = report();
    assert_eq!(
        waiting.text,
        "Waiting for display. Connect a display, then Retry."
    );
    assert!(waiting.retry);
    jobs.send(Job(6, Action::Retry, 0)).unwrap();
    assert!(report().text.contains("Restored next on All Displays"));
    assert_eq!(read("source"), "all-two");
    assert_eq!(fs::read(&disk).unwrap(), bytes);

    // Missing at startup retains precisely the new requested source and settings.
    fs::write(root.join("absent"), "").unwrap();
    let relative = RenderPreferences {
        render_scale_percent: Some(75),
        resolution: None,
        ..render
    };
    apply(7, "all-three", all, relative, AudioMode::SystemPlayback);
    let waiting = report();
    assert_eq!(
        waiting.text,
        "Waiting for display. Connect a display, then Retry."
    );
    assert_eq!(waiting.waiting_apply, Some(7));
    assert_eq!(waiting.confirmed_apply, None);
    assert_eq!(fs::read(&disk).unwrap(), bytes);
    fs::remove_file(root.join("absent")).unwrap();
    fs::remove_file(&path).unwrap();
    jobs.send(Job(8, Action::Retry, 0)).unwrap();
    let confirmed = report();
    assert!(
        confirmed
            .text
            .contains("Confirmed next on All Displays (revision 10)")
    );
    assert_eq!(confirmed.confirmed_apply, Some(7));
    assert_eq!(confirmed.waiting_apply, None);
    assert_eq!(
        read("argv"),
        "--all-displays\n--render-scale\n0.75\n--frame-rate\n24\n--audio-reactive"
    );
    assert_eq!(
        store::load(&dir)
            .unwrap()
            .unwrap()
            .profile
            .single()
            .unwrap()
            .render,
        relative
    );
    assert_eq!(read("source"), "all-three");
    // Returning to a literal name preserves the old launch order.
    apply(9, "named", name, render, AudioMode::SystemPlayback);
    assert!(report().text.contains("revision 11"));
    assert_eq!(
        read("argv"),
        "--audio-reactive\n--output\nAll Displays\n--resolution\n320x240\n--frame-rate\n24"
    );
    let last = read("pid");
    let before = fs::read(&disk).unwrap();
    jobs.send(Job(
        10,
        Action::Apply(
            ShaderSource::Library(path),
            DisplayTarget::All,
            render,
            AudioMode::Off,
            AudioRecipe::SoftGlow,
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            store::FULL_BRIGHTNESS,
        ),
        0,
    ))
    .unwrap();
    assert!(report().text.contains("Soft Glow requires enabled audio."));
    assert_eq!(read("pid"), last);
    assert!(Path::new("/proc").join(&last).exists());
    assert_eq!(fs::read(&disk).unwrap(), before);
    drop(jobs);
    worker.join().unwrap();
    assert!(!Path::new("/proc").join(last).exists());
}

#[test]
fn unsupported_saved_profile_blocks_inspection_and_restore_without_rewriting() {
    let root = tempfile::tempdir().unwrap();
    let c = quiet_fixture(root.path());
    private_dir(&c.dir).unwrap();
    let profile = crate::pipes::fixture();
    store::save_confirmed(&c.dir, None, &profile).unwrap();
    let path = c.dir.join(store::PROFILE_FILENAME);
    // Pipes is supported with an optional executable. A completely unknown
    // engine still requires inspection and must not be rewritten or launched.
    let original = fs::read_to_string(&path)
        .unwrap()
        .replace("kind = \"pipes\"", "kind = \"future-engine\"")
        .into_bytes();
    fs::write(&path, &original).unwrap();
    for action in [Action::LoadDraft, Action::Restore, Action::Retry] {
        let mut c = quiet_fixture(root.path());
        let error = c.work(Job(1, action, 0)).unwrap_err();
        assert!(error.contains("future-engine"), "{error}");
        assert!(c.active.shared().is_none());
        assert!(c.recovery);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    assert!(!root.path().join("pid").exists());
}

fn pipes_fixture(root: &Path) -> Controller {
    let mut c = quiet_fixture(root);
    c.pipes_renderer = Some(crate::pipes::mock_binary(root));
    c
}

fn pipes_pid(root: &Path) -> PathBuf {
    Path::new("/proc").join(fs::read_to_string(root.join("native")).unwrap())
}

#[test]
fn pipes_handoff_reaps_microphone_and_never_reuses_capture_consent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = pipes_fixture(root);
    let mic = AudioMode::Microphone;
    assert!(c.work(Job(1, audio_apply(root, mic, 100), 0)).is_err());
    c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
    let mic_pid = Path::new("/proc").join(fs::read_to_string(root.join("pid")).unwrap());
    let mut ui = crate::settings::Settings {
        generation: 2,
        ..Default::default()
    };
    ui.report(c.report(2, String::new(), false));
    assert_eq!(ui.live_microphone(), Some(mic));

    let profile = crate::pipes::fixture();
    ui.generation = 3;
    let mut capture_cleared_before_native_start = false;
    c.work_reporting(
        Job(3, Action::ApplyPipes(profile.clone()), 0),
        &mut |progress| {
            assert!(!mic_pid.exists());
            assert!(progress.save_progress);
            if progress.text.starts_with("Microphone stopped.") {
                assert!(!root.join("native").exists());
                capture_cleared_before_native_start = true;
            }
            ui.report(progress);
            assert_eq!(ui.live_microphone(), None);
        },
    )
    .unwrap();
    assert!(capture_cleared_before_native_start);
    let native = pipes_pid(root);
    assert!(native.exists() && !mic_pid.exists());
    assert!(matches!(c.active.shared(), Some(OwnedRenderer::Pipes(_))));
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, profile);
    ui.report(c.report(3, String::new(), false));
    assert_eq!(ui.live_microphone(), None);
    assert!(ui.microphone_prompt.is_none());

    assert!(c.work(Job(4, audio_apply(root, mic, 100), 0)).is_err());
    assert!(
        native.exists(),
        "draft must not replace the running wallpaper before consent"
    );
    c.work(Job(5, Action::ConfirmMicrophone(4), 0)).unwrap();
    assert!(!native.exists());
    assert_eq!(paper(&c).audio, mic);
}

#[test]
fn pipes_waiting_retries_without_saving_and_output_loss_reaps_confirmed_child() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = pipes_fixture(root);
    fs::write(root.join("wait"), "").unwrap();
    let mut profile = crate::pipes::fixture();
    profile.selected_output = DisplayTarget::Named("TEST-2".into());
    assert!(
        c.work(Job(1, Action::ApplyPipes(profile.clone()), 0))
            .unwrap()
            .contains("Waiting for display: TEST-2")
    );
    assert!(!pipes_pid(root).exists() && c.waiting.is_some());
    assert!(store::load(&c.dir).unwrap().is_none());
    fs::remove_file(root.join("wait")).unwrap();
    c.work(Job(2, Action::Retry, 0)).unwrap();
    let confirmed = store::load(&c.dir).unwrap().unwrap();
    assert_eq!(confirmed.profile, profile);
    let native = pipes_pid(root);
    let (tx, rx) = mpsc::channel();
    let (reports, report_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || c.run(rx, |r| reports.send(r).unwrap()));
    fs::write(root.join("lose-output"), "").unwrap();
    let report = report_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(
        report.text.contains("Waiting for display: TEST-2"),
        "{}",
        report.text
    );
    assert_eq!(report.playback, Playback::Idle);
    assert!(report.retry && !native.exists());
    drop(tx);
    worker.join().unwrap();
    assert_eq!(
        store::load(&root.join("config")).unwrap().unwrap(),
        confirmed
    );
}

#[test]
fn pipes_pause_resume_apply_from_paused_and_quiet_preserve_policy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = pipes_fixture(root);
    let mut p = crate::pipes::fixture();
    c.work(Job(1, Action::ApplyPipes(p.clone()), 0)).unwrap();
    let saved = fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap();
    let pid = pipes_pid(root);
    c.work(Job(2, Action::Pause, 0)).unwrap();
    assert!(!pid.exists() && c.paused);
    c.work(Job(3, Action::Resume, 0)).unwrap();
    assert_eq!(
        fs::read(c.dir.join(store::PROFILE_FILENAME)).unwrap(),
        saved
    );
    let pid = pipes_pid(root);
    c.work(Job(4, Action::Pause, 0)).unwrap();
    assert!(!pid.exists());
    p.render.fps_cap = Some(360);
    c.work(Job(5, Action::ApplyPipes(p.clone()), 0)).unwrap();
    let pid = pipes_pid(root);
    assert!(pid.exists() && !c.paused);
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, p);

    c.work(Job(6, Action::SetQuiet(true), 0)).unwrap();
    let epoch = c.quiet.epoch;
    assert!(!pid.exists() && c.paused);
    assert!(
        c.work(Job(7, Action::ApplyPipes(p), epoch))
            .unwrap_err()
            .contains("Quiet mode")
    );
    assert!(
        c.work(Job(8, Action::Resume, epoch))
            .unwrap_err()
            .contains("Quiet mode")
    );
    c.work(Job(9, Action::SetQuiet(false), epoch)).unwrap();
    assert!(c.active.shared().is_none());
    c.work(Job(10, Action::Resume, c.quiet.epoch)).unwrap();
    let pid = pipes_pid(root);
    drop(c);
    assert!(!pid.exists());
}

#[test]
fn missing_pipes_load_and_resume_leave_saved_bytes_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = quiet_fixture(root);
    private_dir(&c.dir).unwrap();
    let pipes = crate::pipes::fixture();
    store::save_confirmed(&c.dir, None, &pipes).unwrap();
    let file = c.dir.join(store::PROFILE_FILENAME);
    let raw = fs::read(&file).unwrap();
    assert!(
        c.work(Job(1, Action::LoadDraft, 0))
            .unwrap()
            .contains("external paperpipes")
    );
    assert!(!c.recovery && c.restored_pipes.is_none());
    assert!(
        c.work(Job(2, Action::Resume, 0))
            .unwrap_err()
            .contains("external paperpipes")
    );
    assert_eq!(fs::read(&file).unwrap(), raw);
    assert_eq!(c.saved.as_ref().unwrap().profile, pipes);
    assert!(c.active.shared().is_none());
}

#[test]
fn failed_pipes_handoff_restores_silent_papertoy_from_confirmed_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = pipes_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    let saved = store::load(&c.dir).unwrap();
    fs::write(root.join("exit"), "").unwrap();
    let err = c
        .work(Job(2, Action::ApplyPipes(crate::pipes::fixture()), 0))
        .unwrap_err();
    assert!(
        err.contains("Cannot start 3D Pipes") && err.contains("Restored music"),
        "{err}"
    );
    assert_eq!(paper(&c).audio, AudioMode::Off);
    assert!(!pipes_pid(root).exists());
    assert_eq!(store::load(&c.dir).unwrap(), saved);
}

#[test]
fn failed_pipes_handoff_never_launches_a_peers_newer_audio_wallpaper() {
    for inspect_peer in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let a_root = dir.path().join("a");
        let b_root = dir.path().join("b");
        fs::create_dir(&a_root).unwrap();
        fs::create_dir(&b_root).unwrap();
        let mut a = pipes_fixture(&a_root);
        a.work(Job(1, audio_apply(&a_root, AudioMode::Off, 100), 0))
            .unwrap();
        let prior = a.saved.clone();
        let prior_pid = a_root.join("pid");
        let original = fs::read_to_string(&prior_pid).unwrap();

        let mut b = Controller::new(
            quiet_fixture(&b_root).bin,
            b_root.clone(),
            a.dir.clone(),
            Default::default(),
        );
        b.work(Job(1, Action::LoadDraft, 0)).unwrap();
        b.work(Job(
            2,
            audio_apply(&b_root, AudioMode::SystemPlayback, 100),
            0,
        ))
        .unwrap();
        assert_eq!(paper(&b).audio, AudioMode::SystemPlayback);
        let peer = store::load(&a.dir).unwrap().unwrap();
        let peer_pid = Path::new("/proc").join(fs::read_to_string(b_root.join("pid")).unwrap());
        assert_ne!(Some(&peer), prior.as_ref());
        if inspect_peer {
            a.work(Job(9, Action::LoadDraft, 0)).unwrap();
            assert_eq!(a.saved.as_ref(), Some(&peer));
            assert_eq!(paper(&a).audio, AudioMode::Off);
        }
        let before = a.saved.clone();
        fs::write(a_root.join("exit"), "").unwrap();
        let error = a
            .work(Job(2, Action::ApplyPipes(crate::pipes::fixture()), 0))
            .unwrap_err();
        assert!(
            error.contains("Cannot start 3D Pipes") && error.contains("no wallpaper was restarted"),
            "{error}"
        );
        assert!(a_root.join("native").exists() && !pipes_pid(&a_root).exists());
        assert!(!Path::new("/proc").join(original).exists() && a.active.shared().is_none());
        assert!(peer_pid.exists());
        assert_eq!(a.saved, before);
        assert_eq!(store::load(&a.dir).unwrap(), Some(peer));
        assert!(a.recovery && a.defer_restore);
        a.work(Job(3, Action::Retry, 0)).unwrap();
        assert!(
            a.active.shared().is_none(),
            "Retry after a conflict must only inspect the profile"
        );
    }
}

#[test]
fn interrupted_pipes_publication_replaces_the_confirmed_glsl_cue_without_confirming_playback() {
    use crate::{
        catalog::Listing,
        settings::{Settings, Workspace, view},
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = pipes_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    let source = root.join("music.glsl");
    c.work(Job(2, Action::LoadDraft, 0)).unwrap();
    let (jobs, incoming) = mpsc::sync_channel(2);
    let mut ui = Settings {
        profile_dir: c.dir.clone(),
        generation: 2,
        pipes_renderer: c.pipes_renderer.clone(),
        worker: Some(jobs),
        ..Default::default()
    };
    ui.refresh(Arc::new(Listing {
        files: vec![source.clone()],
        ..Default::default()
    }));
    ui.report(c.report(2, String::new(), false));
    assert_eq!(ui.confirmed_shader.as_ref(), Some(&source));
    ui.switch_workspace(Workspace::Pipes);

    let (entered, held) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let _hook = store::test_hooks::before_next_replace(&c.dir, move || {
        entered.send(()).map_err(io::Error::other)?;
        blocked
            .recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)
    });
    let profile = crate::pipes::fixture();
    let result = std::thread::scope(|scope| {
        let pending = profile.clone();
        let apply = scope.spawn(|| c.work(Job(3, Action::ApplyPipes(pending), 0)));
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        let native = pipes_pid(root);
        fs::write(root.join("lose-output"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while native.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let stopped_before_publication = !native.exists();
        release.send(()).unwrap();
        assert!(stopped_before_publication);
        apply.join().unwrap()
    });
    let error = result.unwrap_err();
    assert!(
        error.contains("playback unconfirmed") && error.contains("Candidate is visible"),
        "{error}"
    );
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, profile);
    let report = c.report(3, error, false);
    assert_eq!(report.playback, Playback::Idle);
    assert!(report.confirmed_apply.is_none() && report.saved_pipes);
    ui.generation = 3;
    ui.report(report);
    assert!(ui.confirmed_shader.is_none());
    let mut rt = rune::Runtime::new(ui, view, (900., 650.), rune::Env::new(true, 1.));
    rt.update(|ui, tx| {
        ui.switch_workspace(Workspace::Local);
        ui.apply(tx);
    });
    let job = incoming
        .try_recv()
        .expect("Local Apply must submit the Library file");
    assert!(matches!(&job.1, Action::Apply(ShaderSource::Library(path), ..) if path == &source));
    assert!(c.work(job).unwrap().contains("Confirmed music"));
}

fn drop_fixture(root: &Path) -> Controller {
    let mut c = quiet_fixture(root);
    c.drop_renderer = Some(crate::drop::mock_binary(root));
    c
}

fn drop_pid(root: &Path) -> PathBuf {
    Path::new("/proc").join(fs::read_to_string(root.join("drop-pid")).unwrap())
}

#[test]
fn round8_transient_drop_actions_reach_only_the_active_slot_and_never_save() {
    use crate::drop::LiveAction;
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let mut p = crate::drop::fixture();
        let target = monitor.then(|| "DP-1".to_owned());
        let action = if let Some(key) = &target {
            p.selected_output = DisplayTarget::Named(key.clone());
            Action::PerMonitor(Box::new(Action::ApplyDrop(p.clone())))
        } else {
            Action::ApplyDrop(p.clone())
        };
        c.work(Job(1, action, 0)).unwrap();
        let path = c.dir.join(store::PROFILE_FILENAME);
        let raw = fs::read(&path).unwrap();
        assert!(
            c.work(Job(
                2,
                Action::DropLive(Some("DP-2".into()), LiveAction::Remash(42)),
                0
            ))
            .unwrap_err()
            .contains("No running")
        );
        let pid = drop_pid(root);
        for (id, action) in [
            (3, LiveAction::RandomizeColor(12)),
            (4, LiveAction::UndoColor),
            (5, LiveAction::Remash(9)),
            (6, LiveAction::UndoPreset),
        ] {
            assert!(
                c.work(Job(id, Action::DropLive(target.clone(), action), 0))
                    .unwrap()
                    .contains("unchanged")
            );
        }
        assert_eq!(drop_pid(root), pid);
        assert_eq!(fs::read(&path).unwrap(), raw);
        c.work(Job(7, Action::Pause, 0)).unwrap();
        assert!(!pid.exists());
    }
}

fn round8_apply_monitor_drop(profile: &ConfirmedProfile) -> Action {
    Action::PerMonitor(Box::new(Action::ApplyDrop(profile.clone())))
}

fn round8_monitor_drop(mode: AudioMode) -> ConfirmedProfile {
    let mut profile = crate::drop::fixture();
    profile.selected_output = DisplayTarget::Named("DP-1".into());
    let store::Engine::Drop { settings } = &mut profile.engine else {
        unreachable!()
    };
    settings.audio = mode;
    settings.preset = store::DropPreset::Mashup { seed: 3, dir: None };
    profile
}

fn round8_assert_drop_replaced(root: &Path, old: &Path) {
    let new = drop_pid(root);
    assert_ne!(
        new, old,
        "confirmed intent must replace the transient renderer"
    );
    assert!(!old.exists() && new.exists());
    let args = fs::read_to_string(root.join("drop-args")).unwrap();
    assert!(args.contains("--mashup-seed\n3\n"), "{args}");
}

#[test]
fn round8_unchanged_monitor_apply_replaces_transient_drop() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.drop_renderer = Some(crate::drop::mock_binary(root));
    let profile = round8_monitor_drop(AudioMode::Off);
    c.work(Job(1, round8_apply_monitor_drop(&profile), 0))
        .unwrap();
    let old = drop_pid(root);
    let saved = c.saved.as_ref().unwrap().profile.clone();
    c.work(Job(
        2,
        Action::DropLive(
            Some("DP-1".into()),
            crate::drop::LiveAction::RandomizeColor(42),
        ),
        0,
    ))
    .unwrap();
    assert_eq!(drop_pid(root), old);
    assert!(
        fs::read_to_string(root.join("drop-control"))
            .unwrap()
            .contains("COLOR_ROLL 1 42\n")
    );
    c.work(Job(3, round8_apply_monitor_drop(&profile), 0))
        .unwrap();
    round8_assert_drop_replaced(root, &old);
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, saved);
}

#[test]
fn round8_unchanged_monitor_scene_replaces_transient_drop_but_keeps_peer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.drop_renderer = Some(crate::drop::mock_binary(root));
    let profile = round8_monitor_drop(AudioMode::Off);
    c.work(Job(1, round8_apply_monitor_drop(&profile), 0))
        .unwrap();
    c.work(Job(
        2,
        monitor_apply(root, "DP-2", "peer", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    let old = drop_pid(root);
    let peer = monitor_pid(root, "DP-2");
    let scene = c.saved.as_ref().unwrap().profile.clone();
    c.work(Job(
        3,
        Action::DropLive(Some("DP-1".into()), crate::drop::LiveAction::Remash(42)),
        0,
    ))
    .unwrap();
    assert_eq!(drop_pid(root), old);
    assert!(
        fs::read_to_string(root.join("drop-control"))
            .unwrap()
            .contains("MASHUP 1 42\n")
    );
    c.work(Job(4, Action::ApplyScene(scene.clone()), 0))
        .unwrap();
    round8_assert_drop_replaced(root, &old);
    assert!(peer.exists());
    assert_eq!(monitor_pid(root, "DP-2"), peer);
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, scene);
}

#[test]
fn round8_transient_monitor_drop_requires_fresh_microphone_consent() {
    for recall in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let profile = round8_monitor_drop(AudioMode::Microphone);
        assert!(
            c.work(Job(1, round8_apply_monitor_drop(&profile), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        let old = drop_pid(root);
        let scene = c.saved.as_ref().unwrap().profile.clone();
        let apply = || {
            if recall {
                Action::ApplyScene(scene.clone())
            } else {
                round8_apply_monitor_drop(&profile)
            }
        };
        let path = c.dir.join(store::PROFILE_FILENAME);
        let raw = fs::read(&path).unwrap();
        c.work(Job(
            3,
            Action::DropLive(Some("DP-1".into()), crate::drop::LiveAction::Remash(42)),
            0,
        ))
        .unwrap();
        assert!(
            c.work(Job(4, apply(), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        c.work(Job(5, Action::CancelMicrophone, 0)).unwrap();
        assert!(
            c.work(Job(6, Action::ConfirmMicrophone(4), 0))
                .unwrap_err()
                .contains("expired")
        );
        assert!(
            c.work(Job(7, apply(), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        assert!(old.exists() && drop_pid(root) == old);
        assert_eq!(fs::read(&path).unwrap(), raw);
        c.work(Job(8, Action::ConfirmMicrophone(7), 0)).unwrap();
        round8_assert_drop_replaced(root, &old);
        assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, scene);
        assert!(
            fs::read_to_string(root.join("drop-args"))
                .unwrap()
                .contains("--audio\n--audio-source\nmic\n")
        );
        assert!(
            c.work(Job(9, Action::ConfirmMicrophone(7), 0))
                .unwrap_err()
                .contains("expired")
        );
    }
}

#[test]
fn round8_monitor_resume_restores_transient_drop_but_automatic_recovery_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.drop_renderer = Some(crate::drop::mock_binary(root));
    let profile = round8_monitor_drop(AudioMode::Off);
    c.work(Job(1, round8_apply_monitor_drop(&profile), 0))
        .unwrap();
    let old = drop_pid(root);
    let path = c.dir.join(store::PROFILE_FILENAME);
    let raw = fs::read(&path).unwrap();
    c.work(Job(
        2,
        Action::DropLive(Some("DP-1".into()), crate::drop::LiveAction::Remash(42)),
        0,
    ))
    .unwrap();
    let gate = c.playback_gate().unwrap();
    c.restore_previous(&gate, 3, &mut |_| {}).unwrap();
    drop(gate);
    assert!(old.exists() && drop_pid(root) == old);
    c.work(Job(4, Action::Resume, 0)).unwrap();
    round8_assert_drop_replaced(root, &old);
    assert_eq!(fs::read(&path).unwrap(), raw);
}

#[test]
fn round8_papertoy_replaces_stream_when_app_is_set_changed_or_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = quiet_fixture(root);
    let mut previous = String::new();
    for (id, app) in [None, Some("First Player"), Some("Second Player"), None]
        .into_iter()
        .enumerate()
    {
        let mut action = audio_apply(root, AudioMode::SystemPlayback, 100);
        let Action::Apply(_, _, _, _, _, _, _, _, ref mut audio_app, _) = action else {
            unreachable!()
        };
        *audio_app = app.map(str::to_owned);
        c.work(Job(id as u64 + 1, action, 0)).unwrap();
        let pid = fs::read_to_string(root.join("pid")).unwrap();
        assert_ne!(previous, pid);
        previous = pid;
        let saved = store::load(&c.dir).unwrap().unwrap();
        assert_eq!(saved.profile.single().unwrap().engine.audio_app(), app);
        let flags = wire::launch_args(saved.profile.single().unwrap()).unwrap();
        if let Some(app) = app {
            assert!(flags.windows(5).any(|flags| flags
                == [
                    "--audio-reactive",
                    "--audio-capture",
                    "desktop",
                    "--audio-app",
                    app
                ]));
        } else {
            assert!(!flags.contains(&"--audio-app".into()));
        }
    }
}

#[test]
fn milkdrop_fx_and_mashup_keep_the_child_in_shared_and_monitor_transactions() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let mut p = crate::drop::fixture();
        let preset = |seed| store::DropPreset::Mashup { seed, dir: None };
        let edit = |p: &mut ConfirmedProfile, seed, vignette: f64, chromatic: f64| {
            let store::Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.preset = preset(seed);
            settings.vignette = vignette.try_into().unwrap();
            settings.chromatic = chromatic.try_into().unwrap();
        };
        let apply = |p| {
            if monitor {
                Action::PerMonitor(Box::new(Action::ApplyDrop(p)))
            } else {
                Action::ApplyDrop(p)
            }
        };
        if monitor {
            p.selected_output = DisplayTarget::Named("DP-1".into());
        }
        edit(&mut p, 1, 0., 0.);
        c.work(Job(1, apply(p.clone()), 0)).unwrap();
        let pid = drop_pid(root);
        edit(&mut p, 1, 0.53, 0.11);
        c.work(Job(2, apply(p.clone()), 0)).unwrap();
        edit(&mut p, u64::MAX, 0., 0.35);
        c.work(Job(3, apply(p.clone()), 0)).unwrap();
        assert_eq!(drop_pid(root), pid);
        let commands = fs::read_to_string(root.join("drop-control")).unwrap();
        assert!(
            commands.contains("FX 1 blend=") && commands.contains("vignette=0.53 chromatic=0.11")
        );
        assert!(
            commands.contains("MASHUP 2 18446744073709551615\n")
                && commands.contains("vignette=0 chromatic=0.35")
        );
        assert_eq!(store::load(&c.dir).unwrap().unwrap().revision, 3);
        assert!(pid.exists());
    }
}

#[test]
fn milkdrop_live_microphone_reuses_only_the_running_stream() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let mut p = crate::drop::fixture();
        if monitor {
            p.selected_output = DisplayTarget::Named("DP-1".into());
        }
        let apply = |p| {
            let action = Action::ApplyDrop(p);
            if monitor {
                Action::PerMonitor(Box::new(action))
            } else {
                action
            }
        };
        let edit = |p: &mut ConfirmedProfile, amount: f64| {
            let store::Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.audio = AudioMode::Microphone;
            settings.vignette = amount.try_into().unwrap();
        };
        edit(&mut p, 0.);
        assert!(
            c.work(Job(1, apply(p.clone()), 0))
                .unwrap_err()
                .contains("confirm microphone")
        );
        c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        let pid = drop_pid(root);
        edit(&mut p, 0.2);
        c.work(Job(3, apply(p.clone()), 0)).unwrap();
        assert!(pid.exists() && drop_pid(root) == pid);
        let prior = fs::read(c.dir.join("launcher.toml")).unwrap();
        edit(&mut p, 0.4);
        let reject = root.join("drop-control-error");
        fs::write(&reject, "").unwrap();
        assert!(
            c.work(Job(4, apply(p), 0))
                .unwrap_err()
                .contains("Confirm microphone capture")
        );
        assert!(!pid.exists() && drop_pid(root) == pid && c.current_audio_owner().is_none());
        assert_eq!(fs::read(c.dir.join("launcher.toml")).unwrap(), prior);
        fs::remove_file(reject).unwrap();
        c.work(Job(5, Action::ConfirmMicrophone(4), 0)).unwrap();
        assert!(drop_pid(root).exists() && drop_pid(root) != pid);
    }
}

#[test]
fn paperx_matched_rejection_keeps_the_previous_child_and_snapshot() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.paperx_renderer = Some(crate::paperx::mock_binary(root));
        let apply = |hack| {
            let mut p = crate::paperx::fixture(hack);
            if monitor {
                p.selected_output = DisplayTarget::Named("DP-1".into());
                Action::PerMonitor(Box::new(Action::ApplyPaperX(p)))
            } else {
                Action::ApplyPaperX(p)
            }
        };
        c.work(Job(1, apply("glmatrix"), 0)).unwrap();
        let pidfile = root.join("paperx-pid");
        let pid = fs::read_to_string(&pidfile).unwrap();
        let saved = c.dir.join("launcher.toml");
        let prior = fs::read(&saved).unwrap();
        let rejected = c.work(Job(2, apply("bad"), 0)).unwrap_err();
        assert!(rejected.contains("UnknownHack"), "{rejected}");
        assert_eq!(fs::read(&saved).unwrap(), prior);
        assert_eq!(fs::read_to_string(pidfile).unwrap(), pid);
        assert!(Path::new("/proc").join(pid).exists());
        assert!(c.work(Job(3, apply("bsod"), 0)).is_ok());
    }
}

#[test]
fn paperx_rotation_preflight_preserves_playback_and_launcher_on_apply_and_scene_recall() {
    use store::{Assignment, PaperXCategory, PaperXRotation};
    for named in [false, true] {
        for recall in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut c = multi_fixture(root);
            c.paperx_renderer = Some(crate::paperx::mock_binary(root));
            let action = |rotation, category, excluded: &[&str]| {
                let mut p = crate::paperx::fixture("glmatrix");
                let store::Engine::PaperX { settings } = &mut p.engine else {
                    unreachable!()
                };
                settings.rotation = rotation;
                settings.category = category;
                settings.excluded_hacks = excluded.iter().map(|id| (*id).into()).collect();
                if named {
                    p.selected_output = DisplayTarget::Named("DP-1".into());
                }
                match (named, recall) {
                    (true, true) => Action::ApplyScene(WallpaperProfile::Independent {
                        assignments: BTreeMap::from([(
                            "DP-1".into(),
                            Assignment {
                                engine: p.engine,
                                render: p.render,
                            },
                        )]),
                        overrides: Default::default(),
                    }),
                    (false, true) => Action::ApplyScene(p.into()),
                    (true, false) => Action::PerMonitor(Box::new(Action::ApplyPaperX(p))),
                    (false, false) => Action::ApplyPaperX(p),
                }
            };
            let mut seq = 0;
            let mut run = |action| {
                seq += 1;
                c.work(Job(seq, action, 0))
            };
            let pidfile = root.join("paperx-pid");
            let saved = root.join("config/launcher.toml");
            let legacy = root.join("legacy-catalog");
            fs::write(&legacy, "").unwrap();
            run(action(PaperXRotation::Fixed, PaperXCategory::All, &[])).unwrap();
            for rotation in [
                PaperXRotation::IntervalSeconds(5),
                PaperXRotation::BeatBars {
                    bars: 1,
                    port: 41925,
                },
            ] {
                let pid = fs::read_to_string(&pidfile).unwrap();
                let prior = fs::read(&saved).unwrap();
                let mut reject = |excluded: &[&str], message: &str| {
                    let error =
                        run(action(rotation, PaperXCategory::Only2d, excluded)).unwrap_err();
                    assert!(error.contains(message), "{error}");
                    assert_eq!(fs::read(&saved).unwrap(), prior);
                    assert_eq!(fs::read_to_string(&pidfile).unwrap(), pid);
                    assert!(Path::new("/proc").join(&pid).exists());
                };
                fs::write(&legacy, "").unwrap();
                reject(&[], "no complete category data");
                fs::remove_file(&legacy).unwrap();
                reject(
                    &["not-a-hack"],
                    "Unknown XScreenSaver exclusion: not-a-hack",
                );
                reject(&["bsod", "xmatrix"], "at least two eligible hacks");
                reject(&["bsod"], "at least two eligible hacks");
                run(action(rotation, PaperXCategory::Only2d, &["glmatrix"])).unwrap();
                assert_ne!(fs::read(&saved).unwrap(), prior);
                assert_ne!(fs::read_to_string(&pidfile).unwrap(), pid);
                assert!(!Path::new("/proc").join(&pid).exists());
            }
        }
    }
}

#[test]
fn old_paperx_transition_rejection_restores_the_confirmed_wallpaper() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("legacy-transition"), "").unwrap();
        let mut c = multi_fixture(root);
        c.paperx_renderer = Some(crate::paperx::mock_binary(root));
        let apply = |transition_ms| {
            let mut p = crate::paperx::fixture("glmatrix");
            let store::Engine::PaperX { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.transition_ms = transition_ms;
            if monitor {
                p.selected_output = DisplayTarget::Named("DP-1".into());
                Action::PerMonitor(Box::new(Action::ApplyPaperX(p)))
            } else {
                Action::ApplyPaperX(p)
            }
        };
        c.work(Job(1, apply(0), 0)).unwrap();
        let saved = c.dir.join("launcher.toml");
        let before = fs::read(&saved).unwrap();
        assert!(c.work(Job(2, apply(400), 0)).is_err());
        assert_eq!(fs::read(saved).unwrap(), before);
        assert_eq!(
            fs::read_to_string(root.join("paperx-control")).unwrap(),
            "TRANSITION 1 400\n"
        );
        let pid = |name| Path::new("/proc").join(fs::read_to_string(root.join(name)).unwrap());
        assert!(!pid("rejected-transition-pid").exists());
        assert!(pid("paperx-pid").exists() && c.active.is_running());
        assert!(
            !fs::read_to_string(root.join("paperx-args"))
                .unwrap()
                .contains("--transition-ms")
        );
    }
}

#[test]
fn paperx_partial_tuning_restarts_or_restores_the_confirmed_wallpaper() {
    for monitor in [false, true] {
        for reject_start in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut c = multi_fixture(root);
            c.paperx_renderer = Some(crate::paperx::mock_binary(root));
            let apply = |fps, scale| {
                let mut p = crate::paperx::fixture("glmatrix");
                let store::Engine::PaperX { settings } = &mut p.engine else {
                    unreachable!()
                };
                settings.fps = fps;
                settings.render_scale = scale;
                if monitor {
                    p.selected_output = DisplayTarget::Named("DP-1".into());
                    Action::PerMonitor(Box::new(Action::ApplyPaperX(p)))
                } else {
                    Action::ApplyPaperX(p)
                }
            };
            let pid =
                || Path::new("/proc").join(fs::read_to_string(root.join("paperx-pid")).unwrap());
            c.work(Job(1, apply(30, 0.75.into()), 0)).unwrap();
            let original = pid();
            assert!(original.exists());
            let saved = c.dir.join("launcher.toml");
            let before = fs::read(&saved).unwrap();
            fs::write(root.join("reject-scale"), "").unwrap();
            if reject_start {
                fs::write(root.join("reject-resized-start"), "").unwrap();
            }

            let result = c.work(Job(2, apply(20, 0.5.into()), 0));
            assert_eq!(
                fs::read_to_string(root.join("paperx-control")).unwrap(),
                "FPS 1 20\nSCALE 2 0.5\n"
            );
            let replacement = pid();
            assert_ne!(replacement, original);
            assert!(!original.exists() && replacement.exists() && c.active.is_running());
            let argv = fs::read_to_string(replacement.join("cmdline")).unwrap();
            let args: Vec<_> = argv.split('\0').collect();
            let option = |name| args[args.iter().position(|arg| *arg == name).unwrap() + 1];
            assert_eq!(option("--hack"), "glmatrix");
            if monitor {
                assert_eq!(option("--output"), "DP-1");
            }
            if reject_start {
                assert!(result.is_err(), "{result:?}");
                let rejected = fs::read_to_string(root.join("rejected-resized-pid")).unwrap();
                assert!(!Path::new("/proc").join(rejected).exists());
                assert_eq!((option("--fps"), option("--render-scale")), ("30", "0.75"));
                assert_eq!(fs::read(saved).unwrap(), before);
            } else {
                result.unwrap();
                assert_eq!((option("--fps"), option("--render-scale")), ("20", "0.5"));
                let doc = store::load(&c.dir).unwrap().unwrap();
                assert_eq!(doc.revision, 2);
                let engine = match &doc.profile {
                    store::WallpaperProfile::Shared(p) if !monitor => &p.engine,
                    store::WallpaperProfile::Independent { assignments, .. } if monitor => {
                        &assignments["DP-1"].engine
                    }
                    other => panic!("unexpected saved wallpaper policy: {other:?}"),
                };
                let settings = crate::paperx::settings(engine).unwrap();
                assert_eq!(settings.fps, 20);
                assert_eq!(f32::from(settings.render_scale), 0.5);
            }
        }
    }
}

#[test]
fn paperx_hot_swap_rolls_back_on_save_error_and_can_be_stopped_during_rollback() {
    for monitor in [false, true] {
        for cancel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut c = multi_fixture(root);
            c.paperx_renderer = Some(crate::paperx::mock_binary(root));
            let apply = move |hack| {
                let mut profile = crate::paperx::fixture(hack);
                if monitor {
                    profile.selected_output = DisplayTarget::Named("DP-1".into());
                }
                let action = Action::ApplyPaperX(profile);
                if monitor {
                    Action::PerMonitor(Box::new(action))
                } else {
                    action
                }
            };
            c.work(Job(1, apply("glmatrix"), 0)).unwrap();
            let pid = Path::new("/proc").join(fs::read_to_string(root.join("paperx-pid")).unwrap());
            let saved = c.dir.join("launcher.toml");
            let previous = fs::read(&saved).unwrap();
            let _hook = store::test_hooks::before_next_replace(&c.dir, || {
                Err(io::Error::other("force HACK rollback"))
            });
            if cancel {
                fs::write(root.join("stall-rollback"), "").unwrap();
            }
            let (sender, reports) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let result = c.work_reporting(Job(2, apply("bsod"), 0), &mut |report| {
                    let _ = sender.send(report);
                });
                (c, result)
            });
            let mut stopped_at = None;
            if cancel {
                let stop = loop {
                    let report = reports.recv_timeout(Duration::from_secs(2)).unwrap();
                    if report.text.contains("Saving wallpaper") {
                        break report.save_stop.unwrap();
                    }
                };
                let deadline = Instant::now() + Duration::from_secs(2);
                while !fs::read_to_string(root.join("paperx-control"))
                    .is_ok_and(|log| log.contains("HACK 2 glmatrix\n"))
                {
                    assert!(Instant::now() < deadline, "rollback never reached paperx");
                    std::thread::sleep(Duration::from_millis(5));
                }
                stopped_at = Some(Instant::now());
                stop.request(false);
            }
            let (c, result) = worker.join().unwrap();
            assert_eq!(fs::read(saved).unwrap(), previous);
            assert_eq!(
                fs::read_to_string(root.join("paperx-control")).unwrap(),
                "HACK 1 bsod\nHACK 2 glmatrix\n"
            );
            assert!(result.is_err(), "{result:?}");
            assert_eq!(pid.exists(), !cancel);
            assert_eq!(c.paused, cancel);
            assert!(c.current_audio_owner().is_none());
            if let Some(start) = stopped_at {
                assert!(start.elapsed() < Duration::from_secs(1));
            }
        }
    }
}

#[test]
fn milkdrop_live_save_failure_reverses_fx_without_restarting() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let mut p = crate::drop::fixture();
        if monitor {
            p.selected_output = DisplayTarget::Named("DP-1".into());
        }
        let apply = |p| {
            let action = Action::ApplyDrop(p);
            if monitor {
                Action::PerMonitor(Box::new(action))
            } else {
                action
            }
        };
        c.work(Job(1, apply(p.clone()), 0)).unwrap();
        let pid = drop_pid(root);
        let prior = fs::read(c.dir.join("launcher.toml")).unwrap();
        let _hook = store::test_hooks::before_next_replace(&c.dir, || {
            Err(io::Error::other("injected save failure"))
        });
        let store::Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.chromatic = 0.42.try_into().unwrap();
        assert!(
            c.work(Job(2, apply(p), 0))
                .unwrap_err()
                .contains("injected save failure")
        );
        assert_eq!(fs::read(c.dir.join("launcher.toml")).unwrap(), prior);
        assert!(pid.exists() && drop_pid(root) == pid);
        let log = fs::read_to_string(root.join("drop-control")).unwrap();
        let mut lines = log.lines();
        assert!(lines.next().unwrap().contains("FX 1 ") && log.contains("chromatic=0.42"));
        assert!(lines.next().unwrap().contains("FX 2 ") && log.contains("chromatic=0 hue="));
        assert!(lines.next().is_none());
    }
}

#[test]
fn milkdrop_stalled_live_rollback_remains_interruptible_until_capture_stops() {
    for monitor in [false, true] {
        for quiet in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut c = multi_fixture(root);
            c.drop_renderer = Some(crate::drop::mock_binary(root));
            let mut p = crate::drop::fixture();
            if monitor {
                p.selected_output = DisplayTarget::Named("DP-1".into());
            }
            let apply = |p| {
                let action = Action::ApplyDrop(p);
                if monitor {
                    Action::PerMonitor(Box::new(action))
                } else {
                    action
                }
            };
            let store::Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.audio = AudioMode::Microphone;
            assert!(c.work(Job(1, apply(p.clone()), 0)).is_err());
            c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
            let pid = drop_pid(root);
            let saved = c.dir.join("launcher.toml");
            let before = fs::read(&saved).unwrap();
            let _hook = store::test_hooks::before_next_replace(&c.dir, || {
                Err(io::Error::other("force live rollback"))
            });
            let store::Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.chromatic = 0.42.try_into().unwrap();
            fs::write(root.join("drop-control-stall-after-first"), "").unwrap();
            let action = apply(p);
            let (send, reports) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let result = c.work_reporting(Job(3, action, 0), &mut |r| {
                    let _ = send.send(r);
                });
                (c, result)
            });
            let (jobs, inbox) = mpsc::sync_channel(2);
            let mut ui = crate::settings::Settings {
                worker: Some(jobs),
                generation: 3,
                ..Default::default()
            };
            while !ui.status.contains("Saving wallpaper") {
                ui.report(reports.recv_timeout(Duration::from_secs(2)).unwrap());
            }
            let log = root.join("drop-control");
            let deadline = Instant::now() + Duration::from_secs(2);
            while !fs::read_to_string(&log).is_ok_and(|log| {
                log.lines()
                    .any(|line| line.contains("FX 2 ") && line.contains("chromatic=0 "))
            }) {
                assert!(
                    Instant::now() < deadline,
                    "reverse FX never reached the child"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(pid.exists() && ui.live_microphone() == Some(AudioMode::Microphone));
            let started = Instant::now();
            ui.send(if quiet {
                Action::SetQuiet(true)
            } else {
                Action::Pause
            });
            let (c, result) = worker.join().unwrap();
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "waited for stalled FX: {result:?}"
            );
            assert!(
                inbox.try_recv().is_err(),
                "stop fell back to the normal inbox"
            );
            assert!(
                result.is_err() && c.paused && c.current_audio_owner().is_none() && !pid.exists()
            );
            assert_eq!(drop_pid(root), pid, "started a replacement");
            assert_eq!(fs::read(&saved).unwrap(), before);
            assert_eq!(c.quiet() == Quiet::On, quiet);
        }
    }
}

#[test]
fn milkdrop_live_save_conflict_preserves_the_peer_revision_and_rolls_back_fx() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let mut p = crate::drop::fixture();
        if monitor {
            p.selected_output = DisplayTarget::Named("DP-1".into());
        }
        let apply = |p| {
            let action = Action::ApplyDrop(p);
            if monitor {
                Action::PerMonitor(Box::new(action))
            } else {
                action
            }
        };
        c.work(Job(1, apply(p.clone()), 0)).unwrap();
        let pid = drop_pid(root);
        let before = c.saved.clone().unwrap();
        let mut peer = before.clone();
        let profile_dir = c.dir.clone();
        let store::Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.vignette = 0.42.try_into().unwrap();
        let error = c
            .work_reporting(Job(2, apply(p), 0), &mut |report| {
                if report.text == "Saving wallpaper…" {
                    let revision =
                        store::save_wallpaper(&profile_dir, Some(&before), &before.profile)
                            .unwrap();
                    peer.revision = revision;
                }
            })
            .unwrap_err();
        assert!(error.contains("changed"), "{error}");
        assert_eq!(peer.revision, before.revision + 1);
        assert_eq!(store::load(&c.dir).unwrap().unwrap(), peer);
        assert!(pid.exists() && drop_pid(root) == pid);
        let log = fs::read_to_string(root.join("drop-control")).unwrap();
        assert!(
            log.contains("vignette=0.42 chromatic=0") && log.contains("vignette=0 chromatic=0")
        );
    }
}

#[test]
fn milkdrop_legacy_start_and_live_timeout_fall_back_without_overlapping_children() {
    for legacy in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = drop_fixture(root);
        fs::write(
            root.join(if legacy {
                "older-drop"
            } else {
                "drop-control-stall"
            }),
            "",
        )
        .unwrap();
        let mut p = crate::drop::fixture();
        c.work(Job(1, Action::ApplyDrop(p.clone()), 0)).unwrap();
        let prior = drop_pid(root);
        if legacy {
            let rejected = fs::read_to_string(root.join("older-drop-rejected")).unwrap();
            assert!(!Path::new("/proc").join(rejected).exists());
            assert!(
                !fs::read_to_string(root.join("drop-args"))
                    .unwrap()
                    .contains("--live-control")
            );
        }
        let store::Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.vignette = 0.4.try_into().unwrap();
        c.work(Job(2, Action::ApplyDrop(p.clone()), 0)).unwrap();
        assert!(drop_pid(root).exists() && !prior.exists());
        assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, p);
        assert_eq!(root.join("drop-control").exists(), !legacy);
    }
}

#[test]
fn stalled_milkdrop_live_reply_can_be_revoked_before_fallback_or_save() {
    for interrupt in ["pause", "quiet", "quit"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = drop_fixture(root);
        let mut p = crate::drop::fixture();
        c.work(Job(1, Action::ApplyDrop(p.clone()), 0)).unwrap();
        let prior = drop_pid(root);
        let old = fs::read(c.dir.join("launcher.toml")).unwrap();
        fs::write(root.join("drop-control-stall"), "").unwrap();
        let store::Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.chromatic = 0.7.try_into().unwrap();
        let mut delivery = None;
        let shutdown = c.stop.clone();
        let started = Instant::now();
        let result = c.work_reporting(Job(2, Action::ApplyDrop(p), 0), &mut |report| {
            if let Some(stop) = report.save_stop
                && delivery.is_none()
            {
                let path = root.join("drop-control");
                let shutdown = shutdown.clone();
                delivery = Some(std::thread::spawn(move || {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !fs::read_to_string(&path).is_ok_and(|s| s.contains("FX")) {
                        assert!(Instant::now() < deadline, "no FX request arrived");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    match interrupt {
                        "quit" => shutdown.store(true, Ordering::Release),
                        "pause" | "quiet" => assert!(stop.request(interrupt == "quiet")),
                        _ => unreachable!(),
                    }
                }));
            }
        });
        delivery
            .expect("interruptible Apply report")
            .join()
            .unwrap();
        assert!(result.is_err() && started.elapsed() < Duration::from_secs(2));
        assert!(!prior.exists() && !c.active.is_running() && !drop_pid(root).exists());
        assert_eq!(fs::read(c.dir.join("launcher.toml")).unwrap(), old);
        assert_eq!(c.quiet() == Quiet::On, interrupt == "quiet");
    }
}

#[test]
fn pipes_style_keeps_the_confirmed_mic_child_in_shared_and_monitor_transactions() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.pipes_renderer = Some(crate::pipes::mock_binary(root));
        let mut p = crate::pipes::fixture();
        if monitor {
            p.selected_output = DisplayTarget::Named("DP-1".into());
        }
        let apply = |profile| {
            if monitor {
                Action::PerMonitor(Box::new(Action::ApplyPipes(profile)))
            } else {
                Action::ApplyPipes(profile)
            }
        };
        let store::Engine::Pipes { audio, .. } = &mut p.engine else {
            unreachable!()
        };
        *audio = AudioMode::Microphone;
        assert!(c.work(Job(1, apply(p.clone()), 0)).is_err());
        c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        let pid = fs::read_to_string(root.join("native")).unwrap();
        let store::Engine::Pipes {
            theme,
            joints,
            camera,
            finish,
            speed,
            pipe_count,
            ..
        } = &mut p.engine
        else {
            unreachable!()
        };
        *theme = store::PipesTheme::Sunset;
        *joints = store::PipesJoints::Teapot;
        *camera = store::PipesCamera::Orbit;
        *finish = store::PipesFinish::Metallic;
        *speed = Some(2.5.try_into().unwrap());
        *pipe_count = Some(4);
        c.work(Job(3, apply(p), 0)).unwrap();
        assert_eq!(fs::read_to_string(root.join("native")).unwrap(), pid);
        assert_eq!(
            fs::read_to_string(root.join("pipes-control")).unwrap(),
            format!(
                "{pid} STYLE 1 theme=sunset joints=teapot camera=orbit finish=metallic speed=2.5 pipes=4\n"
            )
        );
        assert_eq!(store::load(&c.dir).unwrap().unwrap().revision, 2);
        assert_eq!(
            c.current_audio_owner().unwrap().audio(),
            Some(AudioMode::Microphone)
        );
    }
}

#[test]
fn pipes_provisional_style_rollback_is_interruptible_by_pause_quiet_and_quit() {
    for monitor in [false, true] {
        for operation in ["pause", "quiet", "quit"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut c = multi_fixture(root);
            c.pipes_renderer = Some(crate::pipes::mock_binary(root));
            let mut p = crate::pipes::fixture();
            if monitor {
                p.selected_output = DisplayTarget::Named("DP-1".into());
            }
            let apply = |p| {
                if monitor {
                    Action::PerMonitor(Box::new(Action::ApplyPipes(p)))
                } else {
                    Action::ApplyPipes(p)
                }
            };
            c.work(Job(1, apply(p.clone()), 0)).unwrap();
            let pid = Path::new("/proc").join(fs::read_to_string(root.join("native")).unwrap());
            let file = c.dir.join("launcher.toml");
            let before = fs::read(&file).unwrap();
            let _hook = store::test_hooks::before_next_replace(&c.dir, || {
                Err(io::Error::other("force rollback"))
            });
            fs::write(root.join("pipes-stall-rollback"), "").unwrap();
            let store::Engine::Pipes { joints, .. } = &mut p.engine else {
                unreachable!()
            };
            *joints = store::PipesJoints::Teapot;
            let mut interrupt = None;
            let shutdown = c.stop.clone();
            let result = c.work_reporting(Job(2, apply(p), 0), &mut |report| {
                if let Some(stop) = report.save_stop
                    && interrupt.is_none()
                {
                    let shutdown = shutdown.clone();
                    let path = root.join("pipes-control");
                    interrupt = Some(std::thread::spawn(move || {
                        let deadline = Instant::now() + Duration::from_secs(2);
                        while !fs::read_to_string(&path).is_ok_and(|log| log.contains("STYLE 2 ")) {
                            assert!(Instant::now() < deadline, "rollback command wasn't sent");
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if operation == "quit" {
                            shutdown.store(true, Ordering::Release);
                        } else {
                            assert!(
                                stop.request(operation == "quiet"),
                                "rollback stop already closed"
                            );
                        }
                    }));
                }
            });
            interrupt.unwrap().join().unwrap();
            assert!(result.is_err() && !pid.exists() && !c.active.is_running());
            assert_eq!(fs::read(file).unwrap(), before);
            assert_eq!(c.quiet() == Quiet::On, operation == "quiet");
        }
    }
}

#[test]
fn drop_bundled_deck_updates_keep_pid_and_rejected_legacy_commands_replace_it() {
    for monitor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = multi_fixture(root);
        c.drop_renderer = Some(crate::drop::mock_binary(root));
        let mut profile = crate::drop::fixture();
        if monitor {
            profile.selected_output = DisplayTarget::Named("DP-1".into());
        }
        let apply = |p| {
            if monitor {
                Action::PerMonitor(Box::new(Action::ApplyDrop(p)))
            } else {
                Action::ApplyDrop(p)
            }
        };
        let deck_a = |p: &mut ConfirmedProfile, name: &str| {
            let store::Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.preset = store::DropPreset::BundledPreset { name: name.into() };
        };
        let deck_b = |p: &mut ConfirmedProfile, name: Option<&str>| {
            let store::Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.deck_b_bundled = name.map(str::to_owned);
        };
        deck_a(&mut profile, "01-initial.milk");
        c.work(Job(1, apply(profile.clone()), 0)).unwrap();
        let pid = drop_pid(root);
        deck_a(&mut profile, "23-golden-spiral.milk");
        deck_b(&mut profile, Some("19-everforest-canopy.milk"));
        let store::Engine::Drop { settings } = &mut profile.engine else {
            unreachable!()
        };
        settings.bloom = 0.25.try_into().unwrap();
        c.work(Job(2, apply(profile.clone()), 0)).unwrap();
        deck_b(&mut profile, None);
        c.work(Job(3, apply(profile.clone()), 0)).unwrap();
        assert_eq!(drop_pid(root), pid);
        let commands = fs::read_to_string(root.join("drop-control")).unwrap();
        for expected in [
            "PRESET 1 23-golden-spiral.milk",
            "DECK_B 2 19-everforest-canopy.milk",
            "FX 3 blend=",
            "DECK_B 4 off",
        ] {
            assert!(commands.contains(expected), "{commands}");
        }
        fs::write(root.join("drop-legacy-commands"), "").unwrap();
        deck_a(&mut profile, "24-midnight-rain.milk");
        c.work(Job(4, apply(profile.clone()), 0)).unwrap();
        let next = drop_pid(root);
        assert!(!pid.exists() && next != pid && next.exists());
        assert!(
            fs::read_to_string(root.join("drop-control"))
                .unwrap()
                .contains("PRESET 5 24-midnight-rain.milk")
        );
        deck_b(&mut profile, Some("20-plasma-lotus.milk"));
        c.work(Job(5, apply(profile), 0)).unwrap();
        assert!(!next.exists() && drop_pid(root).exists());
        assert_eq!(store::load(&c.dir).unwrap().unwrap().revision, 5);
    }
}

#[test]
fn moving_capture_from_pipes_to_papertoy_requires_fresh_microphone_consent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = multi_fixture(root);
    c.pipes_renderer = Some(crate::pipes::mock_binary(root));
    let mut p = crate::pipes::fixture();
    p.selected_output = DisplayTarget::Named("DP-1".into());
    let store::Engine::Pipes { audio, .. } = &mut p.engine else {
        unreachable!()
    };
    *audio = AudioMode::Microphone;
    let apply = Action::PerMonitor(Box::new(Action::ApplyPipes(p)));
    assert!(
        c.work(Job(1, apply, 0))
            .unwrap_err()
            .contains("confirm microphone")
    );
    assert!(!root.join("native").exists());
    assert_eq!(
        c.report(1, String::new(), false)
            .microphone_prompt
            .unwrap()
            .1,
        AudioMode::Microphone
    );
    c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
    let native = Path::new("/proc").join(fs::read_to_string(root.join("native")).unwrap());
    assert!(native.exists());
    assert_eq!(
        c.current_audio_owner().unwrap().audio(),
        Some(AudioMode::Microphone)
    );
    c.work(Job(
        3,
        monitor_apply(root, "DP-2", "two", AudioMode::Off, 100, None),
        0,
    ))
    .unwrap();
    assert!(
        c.work(Job(4, Action::MoveAudio("DP-2".into()), 0))
            .unwrap_err()
            .contains("confirm microphone")
    );
    assert!(native.exists());
    c.work(Job(5, Action::ConfirmMicrophone(4), 0)).unwrap();
    assert!(!native.exists());
    assert_eq!(c.current_audio_owner().unwrap().output().label(), "DP-2");
    assert_eq!(
        c.current_audio_owner().unwrap().audio(),
        Some(AudioMode::Microphone)
    );
    assert!(c.work(Job(6, Action::ConfirmMicrophone(4), 0)).is_err());
}

#[test]
fn failed_drop_handoff_restores_only_the_owned_revision() {
    for peer_changed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut c = drop_fixture(root);
        c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
            .unwrap();
        let saved = c.saved.clone().unwrap();
        if peer_changed {
            store::save_confirmed(&c.dir, Some(&saved), &crate::pipes::fixture()).unwrap();
        }
        let visible = store::load(&c.dir).unwrap();
        let original = Path::new("/proc").join(fs::read_to_string(root.join("pid")).unwrap());
        fs::write(root.join("drop-error"), "").unwrap();
        let err = c
            .work(Job(2, Action::ApplyDrop(crate::drop::fixture()), 0))
            .unwrap_err();
        assert!(err.contains("BadPreset"), "{err}");
        assert!(!original.exists() && !drop_pid(root).exists());
        assert_eq!(store::load(&c.dir).unwrap(), visible);
        if peer_changed {
            assert!(
                err.contains("no wallpaper was restarted") && c.active.shared().is_none(),
                "{err}"
            );
            c.work(Job(3, Action::Retry, 0)).unwrap();
            assert!(c.active.shared().is_none());
        } else {
            assert!(err.contains("Restored music"), "{err}");
            assert_eq!(paper(&c).audio, AudioMode::Off);
        }
    }
}

#[test]
fn drop_microphone_consent_is_nonblanking_and_consumed_on_start_and_failed_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = drop_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    let original = Path::new("/proc").join(fs::read_to_string(root.join("pid")).unwrap());
    let mut profile = crate::drop::fixture();
    let store::Engine::Drop { settings } = &mut profile.engine else {
        unreachable!()
    };
    settings.audio = AudioMode::Microphone;
    assert!(
        c.work(Job(2, Action::ApplyDrop(profile.clone()), 0))
            .unwrap_err()
            .contains("confirm microphone")
    );
    assert!(original.exists() && !root.join("drop-pid").exists());
    assert_eq!(
        c.report(2, String::new(), false).microphone_prompt,
        Some((2, AudioMode::Microphone, "MilkDrop on All Displays".into()))
    );
    c.work(Job(3, Action::CancelMicrophone, 0)).unwrap();
    assert!(c.work(Job(4, Action::ConfirmMicrophone(2), 0)).is_err());
    assert!(original.exists());
    assert!(
        c.work(Job(5, Action::ApplyDrop(profile.clone()), 0))
            .is_err()
    );
    c.work(Job(6, Action::ConfirmMicrophone(5), 0)).unwrap();
    let live = drop_pid(root);
    assert!(!original.exists() && live.exists());
    assert!(
        fs::read_to_string(root.join("drop-args"))
            .unwrap()
            .contains("--audio\n--audio-source\nmic")
    );
    assert_eq!(
        c.report(6, String::new(), false).running_audio,
        Some(AudioMode::Microphone)
    );
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, profile);
    c.work(Job(7, Action::Pause, 0)).unwrap();
    assert!(!live.exists());
    assert!(
        c.work(Job(8, Action::Resume, 0))
            .unwrap_err()
            .contains("confirm microphone")
    );
    assert!(!drop_pid(root).exists());
    c.work(Job(9, Action::ConfirmMicrophone(8), 0)).unwrap();
    let live = drop_pid(root);
    fs::write(root.join("drop-error"), "").unwrap();
    let err = c
        .work(Job(10, Action::ApplyDrop(crate::drop::fixture()), 0))
        .unwrap_err();
    assert!(err.contains("Resume and confirm"), "{err}");
    assert!(!live.exists() && !drop_pid(root).exists() && c.paused);
    assert!(c.active.shared().is_none() && c.microphone_prompt.is_none());
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, profile);
}

#[test]
fn waiting_drop_handoff_keeps_previous_wallpaper_and_can_retry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = drop_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    let saved = c.saved.clone();
    fs::write(root.join("drop-wait"), "").unwrap();
    let text = c
        .work(Job(2, Action::ApplyDrop(crate::drop::fixture()), 0))
        .unwrap();
    assert!(
        text.contains("Waiting for display") && text.contains("Restored music"),
        "{text}"
    );
    assert!(c.retry && c.waiting.is_some() && c.active.shared().unwrap().papertoy().is_some());
    assert!(!drop_pid(root).exists());
    assert_eq!(store::load(&c.dir).unwrap(), saved);
    fs::remove_file(root.join("drop-wait")).unwrap();
    assert!(
        c.work(Job(3, Action::Retry, 0))
            .unwrap()
            .contains("Confirmed MilkDrop")
    );
}

#[test]
fn interrupted__replaces_the_confirmed_glsl_cue_without_confirming_playback() {
    use crate::{
        catalog::Listing,
        settings::{Settings, Workspace, view},
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut c = drop_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
        .unwrap();
    let source = root.join("music.glsl");
    c.work(Job(2, Action::LoadDraft, 0)).unwrap();
    let (jobs, incoming) = mpsc::sync_channel(2);
    let mut ui = Settings {
        profile_dir: c.dir.clone(),
        generation: 2,
        drop_renderer: c.drop_renderer.clone(),
        worker: Some(jobs),
        ..Default::default()
    };
    ui.refresh(Arc::new(Listing {
        files: vec![source.clone()],
        ..Default::default()
    }));
    ui.report(c.report(2, String::new(), false));
    assert_eq!(ui.confirmed_shader.as_ref(), Some(&source));
    ui.switch_workspace(Workspace::Drop);

    let (entered, held) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let _hook = store::test_hooks::before_next_replace(&c.dir, move || {
        entered.send(()).map_err(io::Error::other)?;
        blocked
            .recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)
    });
    let profile = crate::drop::fixture();
    let result = std::thread::scope(|scope| {
        let pending = profile.clone();
        let apply = scope.spawn(|| c.work(Job(3, Action::ApplyDrop(pending), 0)));
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        let native = drop_pid(root);
        fs::write(root.join("drop-lose-output"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while native.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let stopped_before_publication = !native.exists();
        release.send(()).unwrap();
        assert!(stopped_before_publication);
        apply.join().unwrap()
    });
    let error = result.unwrap_err();
    assert!(
        error.contains("playback unconfirmed") && error.contains("Candidate is visible"),
        "{error}"
    );
    assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, profile);
    let report = c.report(3, error, false);
    assert_eq!(report.playback, Playback::Idle);
    assert!(report.confirmed_apply.is_none() && report.saved_drop);
    ui.generation = 3;
    ui.report(report);
    assert!(ui.confirmed_shader.is_none());
    let mut rt = rune::Runtime::new(ui, view, (900., 650.), rune::Env::new(true, 1.));
    rt.update(|ui, tx| {
        ui.switch_workspace(Workspace::Local);
        ui.apply(tx);
    });
    let job = incoming
        .try_recv()
        .expect("Local Apply must submit the Library file");
    assert!(matches!(&job.1, Action::Apply(ShaderSource::Library(path), ..) if path == &source));
    assert!(c.work(job).unwrap().contains("Confirmed music"));
}

fn drop_with_deck_b(path: &Path) -> ConfirmedProfile {
    let mut profile = crate::drop::fixture();
    let store::Engine::Drop { settings } = &mut profile.engine else {
        unreachable!()
    };
    settings.deck_b = Some(path.to_str().unwrap().into());
    profile
}

#[test]
fn milkdrop_preflight_stop_survives_delayed_reports_and_stops_capture_during_save() {
    use crate::settings::Settings;
    for quiet in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut c = drop_fixture(root);
        c.work(Job(1, audio_apply(root, AudioMode::Off, 100), 0))
            .unwrap();
        let dir = c.dir.clone();
        let deck = root.join("deck.milk");
        fs::write(&deck, "").unwrap();
        let mut profile = drop_with_deck_b(&deck);
        let store::Engine::Drop { settings } = &mut profile.engine else {
            unreachable!()
        };
        settings.audio = AudioMode::Microphone;
        let (entered, held) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let _hook = store::test_hooks::before_next_replace(&dir, move || {
            entered.send(()).map_err(io::Error::other)?;
            blocked
                .recv_timeout(Duration::from_secs(10))
                .map_err(io::Error::other)
        });
        let (jobs, rx) = mpsc::sync_channel(1);
        let (report, reports) = mpsc::channel();
        let mut ui = Settings {
            worker: Some(jobs),
            generation: 1,
            ..Default::default()
        };
        ui.report(c.report(1, String::new(), false));
        let worker = std::thread::spawn(move || {
            c.run(rx, |r| {
                let _ = report.send(r);
            });
        });
        let next = || {
            reports
                .recv_timeout(Duration::from_secs(2))
                .expect("controller report")
        };
        ui.send(Action::ApplyDrop(profile.clone()));
        ui.report(next());
        ui.send(Action::ConfirmMicrophone(2));
        let preflight = next();
        assert!(preflight.text.starts_with("Checking MilkDrop preset"));
        ui.report(preflight);

        // Keep the save progress queued while metadata completes, capture
        // starts and the actual profile writer reaches its blocking call.
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        let live = drop_pid(root);
        assert!(live.exists());
        assert!(
            fs::read_to_string(root.join("drop-args"))
                .unwrap()
                .contains("\n--audio\n--audio-source\nmic\n")
        );
        if quiet {
            ui.toggle_quiet();
        } else {
            crate::tray::pause(&mut ui);
        }

        // Consume the queued save progress, but don't deliver it to Settings:
        // the only stop authority Settings saw was the preflight report.
        let saving = next();
        assert_eq!(saving.running_audio, Some(AudioMode::Microphone));
        let stopped = next();
        assert!(stopped.save_progress && stopped.running_audio.is_none());
        assert!(stopped.playback == Playback::Paused && !live.exists());
        assert!(matches!(store::load(&dir), Err(StoreError::Busy)));
        assert_eq!(ui.generation, 3, "stop must not be stranded in the inbox");
        ui.report(stopped);
        if quiet {
            ui.report(next());
            assert_eq!(ui.quiet, Quiet::On);
        }
        release.send(()).unwrap();
        let settled = next();
        assert!(settled.confirmed_apply.is_none() && settled.saved_drop);
        assert!(settled.running_audio.is_none() && !live.exists());
        assert_eq!(store::load(&dir).unwrap().unwrap().profile, profile);
        drop(ui);
        worker.join().unwrap();
    }
}

#[test]
fn milkdrop_stop_after_preflight_prevents_microphone_spawn() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = drop_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Microphone, 100), 0))
        .unwrap_err();
    c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
    let old = Path::new("/proc").join(fs::read_to_string(root.join("pid")).unwrap());
    let saved = c.saved.clone();
    let deck = root.join("deck.milk");
    fs::write(&deck, "").unwrap();
    let mut profile = drop_with_deck_b(&deck);
    let store::Engine::Drop { settings } = &mut profile.engine else {
        unreachable!()
    };
    settings.audio = AudioMode::Microphone;
    c.work(Job(3, Action::ApplyDrop(profile), 0)).unwrap_err();
    let mut preflight = None;
    let text = c
        .work_reporting(Job(4, Action::ConfirmMicrophone(3), 0), &mut |r| {
            if r.text.starts_with("Checking MilkDrop preset") {
                preflight = r.save_stop;
            } else if r.text.starts_with("Microphone stopped. Starting MilkDrop") {
                // Preflight is done and the old renderer is reaped, but the new
                // child has not yet started. Use the original advertised slot.
                assert!(preflight.take().unwrap().request(false));
            }
        })
        .unwrap_err();
    assert!(text.contains("cancelled") && preflight.is_none(), "{text}");
    assert!(c.paused && c.active.shared().is_none());
    assert!(!old.exists() && !root.join("drop-pid").exists());
    assert_eq!(store::load(&c.dir).unwrap(), saved);
}

#[test]
fn pause_quiet_and_quit_stop_recording_while_milkdrop_metadata_is_blocked() {
    use crate::settings::Settings;
    for action in [Some(Action::Pause), Some(Action::SetQuiet(true)), None] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("mock-recorder"), "").unwrap();
        let mut c = drop_fixture(root);
        assert!(
            c.work(Job(1, audio_apply(root, AudioMode::Microphone, 100), 0))
                .is_err()
        );
        c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
        let dir = c.dir.clone();
        let saved = fs::read(dir.join(store::PROFILE_FILENAME)).unwrap();
        let processes = ["pid", "recorder-pid"]
            .map(|file| Path::new("/proc").join(fs::read_to_string(root.join(file)).unwrap()));
        let deck = root.join("stalled deck.milk");
        fs::write(&deck, "").unwrap();
        let (entered, held) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        c.before_preset_metadata = Some(Box::new(move |path| {
            entered.send(path.to_path_buf()).unwrap();
            let _ = blocked.recv_timeout(Duration::from_secs(10));
        }));
        let (jobs, rx) = mpsc::sync_channel(1);
        let (report, reports) = mpsc::channel();
        let (token, quit_workers) = mpsc::channel();
        let mut ui = Settings {
            worker: Some(jobs),
            quit_workers: Some(quit_workers),
            stop: c.stop.clone(),
            drop_renderer: c.drop_renderer.clone(),
            generation: 2,
            ..Default::default()
        };
        ui.report(c.report(2, String::new(), false));
        let worker = std::thread::spawn(move || {
            let _token = token;
            c.run(rx, |r| {
                let _ = report.send(r);
            });
        });
        ui.send(Action::ApplyDrop(drop_with_deck_b(&deck)));
        assert_eq!(held.recv_timeout(Duration::from_secs(5)).unwrap(), deck);
        ui.report(reports.recv_timeout(Duration::from_secs(1)).unwrap());
        assert!(ui.save_stop.is_some());
        assert_eq!(ui.live_microphone(), Some(AudioMode::Microphone));
        assert!(processes.iter().all(|p| p.exists()));
        let quitting = action.is_none();
        let quiet = matches!(action, Some(Action::SetQuiet(true)));
        let start = Instant::now();
        match action {
            Some(Action::Pause) => crate::tray::pause(&mut ui),
            Some(Action::SetQuiet(true)) => ui.toggle_quiet(),
            None => crate::quit(&mut ui),
            _ => unreachable!(),
        }
        let stopped = reports
            .recv_timeout(Duration::from_secs(2))
            .expect("never wait for metadata to stop capture");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "stop waited for the blocked metadata lookup"
        );
        assert!(stopped.running_audio.is_none());
        assert!(processes.iter().all(|p| !p.exists()));
        assert!(!root.join("drop-pid").exists());
        assert_eq!(fs::read(dir.join(store::PROFILE_FILENAME)).unwrap(), saved);
        if !quitting {
            assert!(stopped.playback == Playback::Paused);
            assert_eq!(stopped.quiet, if quiet { Quiet::On } else { Quiet::Off });
            assert!(stopped.save_stop.is_none() && stopped.confirmed_apply.is_none());
            ui.report(stopped);
            assert!(ui.live_microphone().is_none());
        }
        drop(ui);
        // The whole controller, not just playback, must finish before the
        // detached kernel call gets a chance to return.
        worker.join().unwrap();
        release.send(()).unwrap();
    }
}

#[test]
fn milkdrop_preflight_timeout_and_validation_failure_keep_recording_and_allow_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = drop_fixture(root);
    c.work(Job(1, audio_apply(root, AudioMode::Microphone, 100), 0))
        .unwrap_err();
    c.work(Job(2, Action::ConfirmMicrophone(1), 0)).unwrap();
    let original = Path::new("/proc").join(fs::read_to_string(root.join("pid")).unwrap());
    let saved = c.saved.clone();
    let deck = root.join("missing.milk");
    let profile = drop_with_deck_b(&deck);
    let (release, blocked) = mpsc::channel();
    c.before_preset_metadata = Some(Box::new(move |_| {
        let _ = blocked.recv_timeout(Duration::from_secs(10));
    }));
    let start = Instant::now();
    let apply = |c: &mut Controller, id| c.work(Job(id, Action::ApplyDrop(profile.clone()), 0));
    assert!(
        apply(&mut c, 3)
            .unwrap_err()
            .contains("preset check timed out")
    );
    assert!(start.elapsed() < PRESET_PREFLIGHT_TIMEOUT + Duration::from_secs(2));
    assert!(
        apply(&mut c, 4)
            .unwrap_err()
            .contains("earlier MilkDrop preset check")
    );
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !c.preset_preflight.as_ref().unwrap().is_finished() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(apply(&mut c, 5).unwrap_err().contains("Cannot read"));
    assert!(original.exists() && !root.join("drop-pid").exists());
    assert_eq!(paper(&c).audio, AudioMode::Microphone);
    assert_eq!(store::load(&c.dir).unwrap(), saved);
    fs::write(&deck, "").unwrap();
    assert!(apply(&mut c, 6).unwrap().contains("Confirmed MilkDrop"));
    assert!(!original.exists() && drop_pid(root).exists());
}

#[test]
fn late_pause_report_clears_the_shader_and_snapshot_after_a_drop_save() {
    check_drop_saved_engine_report(false);
}

#[test]
fn resume_of_peer_written_drop_clears_the_shader_and_snapshot_without_restoring_the_draft() {
    check_drop_saved_engine_report(true);
}

fn check_drop_saved_engine_report(peer_resume: bool) {
    use crate::{
        catalog::Listing,
        settings::{Settings, Workspace},
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut c = drop_fixture(root);
    c.work(Job(1, bundle_apply(root, AudioMode::Off), 0))
        .unwrap();
    let (jobs, incoming) = mpsc::sync_channel(1);
    let source = root.join("Audio.ptbundle");
    let mut ui = Settings {
        profile_dir: c.dir.clone(),
        generation: 2,
        drop_renderer: c.drop_renderer.clone(),
        worker: Some(jobs),
        ..Default::default()
    };
    ui.refresh(Arc::new(Listing {
        files: vec![source.clone()],
        ..Default::default()
    }));
    c.work(Job(2, Action::LoadDraft, 0)).unwrap();
    ui.report(c.report(2, String::new(), false));
    assert_eq!(ui.confirmed_shader.as_ref(), Some(&source));
    assert!(ui.confirmed_bundle.is_some());

    let mut profile = crate::drop::fixture();
    if peer_resume {
        // Resume should read the new saved engine but keep the current UI
        // workspace and local selection as a library draft.
        ui.send(Action::Pause);
        let text = c.work(incoming.try_recv().unwrap()).unwrap();
        ui.report(c.report(3, text, false));
        store::save_confirmed(&c.dir, c.saved.as_ref(), &profile).unwrap();
        ui.send(Action::Resume);
        let text = c.work(incoming.try_recv().unwrap()).unwrap();
        let resumed = c.report(4, text, false);
        assert!(resumed.restored_drop.is_none());
        assert!(resumed.playback == Playback::Running);
        ui.report(resumed);
        assert!(ui.workspace == Workspace::Local);
    } else {
        ui.switch_workspace(Workspace::Drop);
        let store::Engine::Drop { settings } = &mut profile.engine else {
            unreachable!()
        };
        settings.audio = AudioMode::Microphone;
        ui.send(Action::ApplyDrop(profile.clone()));
        let text = c.work(incoming.try_recv().unwrap()).unwrap_err();
        ui.report(c.report(3, text, false));
        ui.send(Action::ConfirmMicrophone(3));
        let text = c
            .work_reporting(incoming.try_recv().unwrap(), &mut |r| ui.report(r))
            .unwrap();
        assert_eq!(store::load(&c.dir).unwrap().unwrap().profile, profile);
        assert!(ui.save_stop.is_some() && ui.confirmed_bundle.is_some());
        let completed = c.report(4, text, false);
        ui.send(Action::Pause);
        let pause = incoming.try_recv().unwrap();
        assert!(matches!(pause, Job(5, Action::Pause, 0)));
        ui.report(completed); // Superseded by the queued Pause.
        let text = c.work(pause).unwrap();
        ui.report(c.report(5, text, false));
        assert!(ui.playback == Playback::Paused);
    }
    assert!(ui.confirmed_shader.is_none() && ui.confirmed_bundle.is_none());
    let mut rt = rune::Runtime::new(
        ui,
        crate::settings::view,
        (900., 650.),
        rune::Env::new(true, 1.),
    );
    rt.update(|ui, tx| {
        ui.switch_workspace(Workspace::Local);
        assert_eq!(ui.selected(), Some(&source));
        ui.apply(tx);
    });
    let apply = incoming
        .try_recv()
        .expect("Local Apply must use the library file");
    assert!(matches!(&apply.1, Action::Apply(ShaderSource::Library(path), ..) if path == &source));
    assert!(c.work(apply).unwrap().contains("Confirmed Audio"));
}
