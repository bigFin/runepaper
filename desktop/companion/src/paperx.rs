// SPDX-License-Identifier: GPL-3.0-only
//! Optional XScreenSaver adapter. Only owned wallpaper playback may capture audio.
use crate::native::NativeRenderer;
use papertoy_profile_store::{
    ConfirmedProfile, DisplayTarget, Engine, PaperXCategory, PaperXRotation, PaperXSettings,
    valid_paperx_hack,
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub const TITLE: &str = "XScreenSaver";
// paperx serially stops both active and warming producers before reaping
// adopted helpers. Unlike the other engines it needs a full supervisor grace.
pub(crate) const TERM_GRACE: Duration = Duration::from_secs(3);
pub const MISSING: &str = "XScreenSaver is unavailable. Install paperx on PATH or set RUNEPAPER_PAPERX to its executable, then restart RunePaper.";
pub const PREVIEW_HEADER: &[u8] = b"paperx-live/1 384 216 rgba8\n";

pub fn discover() -> Option<PathBuf> {
    crate::native::discover(
        "paperx",
        None,
        std::env::var_os("RUNEPAPER_PAPERX").map(PathBuf::from),
        std::env::var_os("PATH").as_deref(),
    )
}

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Hack {
    pub id: String,
    pub label: String,
    pub description: String,
    pub category: Option<PaperXCategory>,
}

fn clean_catalog(entries: impl IntoIterator<Item = Hack>) -> Vec<Hack> {
    let mut hacks = BTreeMap::new();
    for mut hack in entries {
        hack.id = hack.id.trim().into();
        hack.label = hack.label.trim().into();
        hack.description = hack.description.trim().into();
        if valid_paperx_hack(&hack.id)
            && !hack.label.is_empty()
            && hack.label.len() <= 4096
            && hack.description.len() <= 4096
            && !hack
                .label
                .chars()
                .chain(hack.description.chars())
                .any(char::is_control)
        {
            hacks.entry(hack.id.clone()).or_insert(hack);
        }
    }
    hacks.into_values().collect()
}

fn parse_catalog(bytes: &[u8]) -> Vec<Hack> {
    clean_catalog(bytes.split(|b| *b == b'\n').filter_map(|line| {
        let line = std::str::from_utf8(line).ok()?;
        let mut fields = line.splitn(3, '\t').map(str::trim);
        Some(Hack {
            id: fields.next()?.into(),
            label: fields.next()?.into(),
            description: fields.next()?.into(),
            category: None,
        })
    }))
}

pub fn catalog(bin: &Path, stop: &AtomicBool) -> Result<Vec<Hack>, String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let list = |flag| {
        let mut command = Command::new(bin);
        crate::native::headless(&mut command);
        command.arg(flag);
        crate::validator::bounded(command, &[], deadline, 512 * 1024, Some(stop))
            .map_err(|e| format!("Could not read the paperx hack catalog: {e}"))
    };
    let reply = list("--list-hacks-json")?;
    if reply.status.success()
        && let Ok(entries) = serde_json::from_slice::<Vec<Hack>>(&reply.stdout)
    {
        let hacks = clean_catalog(entries);
        if !hacks.is_empty() {
            return Ok(hacks);
        }
    }
    let reply = list("--list-hacks")?;
    if !reply.status.success() {
        return Err(format!("paperx could not list hacks: {}", reply.status));
    }
    let hacks = parse_catalog(&reply.stdout);
    if hacks.is_empty() {
        return Err("paperx returned no usable hacks.".into());
    }
    Ok(hacks)
}

pub(crate) fn validate_rotation_pool(s: &PaperXSettings, hacks: &[Hack]) -> Result<(), String> {
    if s.rotation.is_fixed() {
        return Ok(());
    }
    let ids: std::collections::BTreeSet<_> = hacks.iter().map(|hack| &hack.id).collect();
    for id in &s.excluded_hacks {
        if !ids.contains(id) {
            return Err(format!("Unknown XScreenSaver exclusion: {id}."));
        }
    }
    if !s.category.is_all() && hacks.iter().any(|hack| hack.category.is_none()) {
        return Err("This paperx catalog has no complete category data. Choose All categories to rotate hacks.".into());
    }
    let excluded: std::collections::BTreeSet<_> = s.excluded_hacks.iter().collect();
    if hacks
        .iter()
        .filter(|hack| s.category.is_all() || hack.category == Some(s.category))
        .filter(|hack| !excluded.contains(&hack.id))
        .take(2)
        .count()
        < 2
    {
        return Err("XScreenSaver rotation needs at least two eligible hacks. Change the category or exclusions.".into());
    }
    Ok(())
}

pub fn settings(engine: &Engine) -> io::Result<&PaperXSettings> {
    match engine {
        Engine::PaperX { settings } => Ok(settings),
        _ => Err(io::Error::other("Expected XScreenSaver settings")),
    }
}

pub fn style(engine: &Engine) -> io::Result<Vec<String>> {
    let s = settings(engine)?;
    s.validate().map_err(io::Error::other)?;
    let mut args = export_style(&s.hack)?.to_vec();
    append_fx(s, &mut args);
    Ok(args)
}

fn append_fx(s: &PaperXSettings, args: &mut Vec<String>) {
    for (flag, value) in ["--beat-pulse", "--beat-glow", "--vignette"]
        .into_iter()
        .zip(s.fx())
    {
        if value != 0. {
            args.extend([flag.into(), value.to_string()]);
        }
    }
}

/// Offline exports use the selected hack, not wallpaper display or tuning.
pub(crate) fn export_style(hack: &str) -> io::Result<[String; 2]> {
    if !valid_paperx_hack(hack) {
        return Err(io::Error::other("Invalid XScreenSaver hack ID"));
    }
    Ok(["--hack".into(), hack.into()])
}

pub(crate) fn scene_export_style(engine: &Engine) -> io::Result<Vec<String>> {
    let s = settings(engine)?;
    s.validate().map_err(io::Error::other)?;
    if s.rotation.is_fixed() {
        style(engine)
    } else {
        let mut args = curated(s);
        append_fx(s, &mut args);
        Ok(args)
    }
}

fn curated(s: &PaperXSettings) -> Vec<String> {
    let mut args = vec![
        "--random-hack".into(),
        "--category".into(),
        s.category.flag().into(),
    ];
    if !s.excluded_hacks.is_empty() {
        args.extend(["--exclude-hacks".into(), s.excluded_hacks.join(",")]);
    }
    args
}

fn tuning(engine: &Engine) -> io::Result<Vec<String>> {
    let mut args = style(engine)?;
    let s = settings(engine)?;
    args.extend([
        "--fps".into(),
        s.fps.to_string(),
        "--render-scale".into(),
        f32::from(s.render_scale).to_string(),
    ]);
    if s.transition_ms != 0 {
        args.extend(["--transition-ms".into(), s.transition_ms.to_string()]);
    }
    Ok(args)
}

pub fn screensaver_args(engine: &Engine) -> io::Result<Vec<String>> {
    let mut args = vec!["--screensaver".into(), "--dismiss-on-input".into()];
    args.extend(tuning(engine)?);
    Ok(args)
}

pub fn args(profile: &ConfirmedProfile) -> io::Result<Vec<String>> {
    profile.validate().map_err(io::Error::other)?;
    let mut args = tuning(&profile.engine)?;
    let s = settings(&profile.engine)?;
    if !s.rotation.is_fixed() {
        args.splice(..2, curated(s));
        match s.rotation {
            PaperXRotation::IntervalSeconds(seconds) => {
                args.extend(["--cycle-seconds".into(), seconds.to_string()]);
            }
            PaperXRotation::BeatBars { bars, port } => args.extend([
                "--beat-clock".into(),
                port.to_string(),
                "--cycle-bars".into(),
                bars.to_string(),
            ]),
            PaperXRotation::Fixed => unreachable!(),
        }
    }
    use papertoy_profile_store::AudioMode;
    if s.audio_mode != AudioMode::Off {
        args.push("--audio".into());
        if s.audio_mode == AudioMode::Microphone {
            args.extend(["--audio-source".into(), "mic".into()]);
        }
        if let Some(app) = &s.audio_app {
            args.extend(["--audio-app".into(), app.clone()]);
        }
    } else if !matches!(s.rotation, PaperXRotation::BeatBars { .. })
        && let Some(port) = s.beat_clock_port()
    {
        args.extend(["--beat-clock".into(), port.to_string()]);
    }
    if let DisplayTarget::Named(name) = &profile.selected_output {
        args.extend(["--output".into(), name.clone()]);
    }
    Ok(args)
}

// A correlated ERR confirms no warm buffer was promoted. Do not flash the
// old wallpaper trying to restart a hack paperx already refused.
// UnknownCommand is excluded so older paperx binaries fall back to restart.
pub fn kept_previous(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<crate::native::ControlRejected>())
        && !crate::native::is_unknown_command(error)
}

pub struct PaperXRenderer {
    pub native: NativeRenderer,
    pub audio: papertoy_profile_store::AudioMode,
    sequence: u64,
}
impl PaperXRenderer {
    pub fn start(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
        microphone_confirmed: bool,
    ) -> io::Result<Option<Self>> {
        let args = args(profile)?;
        let settings = settings(&profile.engine)?;
        if settings.audio_mode.uses_microphone() && !microphone_confirmed {
            return Err(io::Error::other("Microphone needs a new confirmation"));
        }
        let fixed = settings.rotation.is_fixed();
        let start = if fixed {
            NativeRenderer::start_compatible
        } else {
            NativeRenderer::start_mode
        };
        start(
            TITLE,
            bin,
            args,
            profile.selected_output.clone(),
            stop,
            guard,
            // Rotation can recover from a failed initial random hack by warming
            // another one. Allow one full warm-up retry before timing out.
            Duration::from_secs(if fixed { 8 } else { 17 }),
            if fixed { &[1, 2] } else { &[] },
            TERM_GRACE,
        )
        .map(|r| {
            r.map(|native| Self {
                native,
                audio: settings.audio_mode,
                sequence: 0,
            })
        })
    }
    pub fn can_update(&self, old: &ConfirmedProfile, new: &ConfirmedProfile) -> bool {
        self.native.has_control()
            && old.selected_output == new.selected_output
            && new.validate().is_ok()
            && matches!(
                (settings(&old.engine), settings(&new.engine)),
                (Ok(a), Ok(b))
                    if a.rotation.is_fixed() && b.rotation.is_fixed()
                        && a.audio_mode == b.audio_mode && a.audio_app == b.audio_app
                        && a.beat_clock_port() == b.beat_clock_port()
                        && if a.fx() != b.fx() {
                            // Keep this a single acknowledged transaction.
                            a.hack == b.hack && a.fps == b.fps && a.render_scale == b.render_scale
                                && a.transition_ms == b.transition_ms
                        } else if a.transition_ms != b.transition_ms {
                            // Keep transition updates transactional: no later HACK or
                            // SCALE command can fail after changing the duration.
                            a.hack == b.hack && a.fps == b.fps && a.render_scale == b.render_scale
                        } else {
                            (a.fps == b.fps && a.render_scale == b.render_scale) || a.hack == b.hack
                        }
            )
    }
    pub fn update(
        &mut self,
        old: &ConfirmedProfile,
        new: &ConfirmedProfile,
        mut guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.can_update(old, new) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let (a, b) = (settings(&old.engine)?, settings(&new.engine)?);
        guard()?;
        if a.hack != b.hack {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            self.native.control(
                &format!("HACK {seq} {}\n", b.hack),
                seq,
                // The engine can spend up to seven seconds warming a hack.
                Instant::now() + Duration::from_secs(8),
                guard,
            )?;
            return Ok(());
        }
        let mut mutated = false;
        let mut send =
            |command: String, seq: u64, timeout: Duration, mutated: bool| -> io::Result<()> {
                match self
                    .native
                    .control(&command, seq, Instant::now() + timeout, &mut guard)
                {
                    Ok(()) => Ok(()),
                    Err(error) if crate::native::is_unknown_command(&error) => {
                        Err(io::Error::new(io::ErrorKind::Unsupported, error))
                    }
                    Err(error) if mutated => Err(io::Error::other(error.to_string())),
                    Err(error) => Err(error),
                }
            };
        if a.fx() != b.fx() {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            return send(
                format!(
                    "FX {seq} pulse={} glow={} vignette={}\n",
                    b.beat_pulse, b.beat_glow, b.vignette
                ),
                seq,
                Duration::from_secs(2),
                false,
            );
        }
        if a.transition_ms != b.transition_ms {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            return send(
                format!("TRANSITION {seq} {}\n", b.transition_ms),
                seq,
                Duration::from_secs(2),
                false,
            );
        }
        if a.fps != b.fps {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            send(
                format!("FPS {seq} {}\n", b.fps),
                seq,
                Duration::from_secs(2),
                false,
            )?;
            mutated = true;
        }
        if a.render_scale != b.render_scale {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            send(
                format!("SCALE {seq} {}\n", f32::from(b.render_scale)),
                seq,
                // SCALE warms a resized Xvfb/hack pair, just like HACK.
                Duration::from_secs(8),
                mutated,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn fixture(hack: &str) -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::PaperX {
            settings: PaperXSettings {
                hack: hack.into(),
                ..Default::default()
            },
        },
        selected_output: DisplayTarget::All,
        render: Default::default(),
        overrides: Default::default(),
    }
}

#[cfg(test)]
pub(crate) fn mock_binary(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let shebang = include_str!("controller/mock_renderer.py")
        .lines()
        .next()
        .unwrap();
    let path = root.join("paperx");
    std::fs::write(
        &path,
        format!(
            "{shebang}\n{}",
            r#"
import os, pathlib, signal, sys, time
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
if args == ['--list-hacks']:
    print('bsod\tBSOD\tTwo dimensional\nxmatrix\tXMatrix\tTwo dimensional\nglmatrix\tGLMatrix\tOpenGL')
    sys.exit(0)
if args == ['--list-hacks-json']:
    if (root/'legacy-catalog').exists(): sys.exit(1)
    import json
    print(json.dumps([dict(id=id, label=id, description='', category=category)
                      for id, category in [('bsod', '2d'), ('xmatrix', '2d'), ('glmatrix', 'gl')]]))
    sys.exit(0)
fd = int(args[args.index('--status-fd') + 1]); assert fd >= 3
assert (root/'allow-audio').exists() or not any(a.startswith('--audio') for a in args)
live = '--live-control' in args
assert not (live and ('--cycle-seconds' in args or '--cycle-bars' in args))
if live and (root/'legacy').exists():
    (root/'legacy-pid').write_text(str(os.getpid()))
    os.close(fd)
    time.sleep(.04)
    sys.exit(1)
if '--transition-ms' in args and (root/'legacy-transition').exists():
    (root/'rejected-transition-pid').write_text(str(os.getpid()))
    sys.exit(3)
if (root/'reject-resized-start').exists() and args[args.index('--render-scale') + 1] == '0.5':
    (root/'rejected-resized-pid').write_text(str(os.getpid()))
    sys.exit(3)
(root/'paperx-args').write_text('\n'.join(args))
(root/'paperx-pid').write_text(str(os.getpid()))
if '--audio-source' in args and args[args.index('--audio-source') + 1] == 'mic':
    with (root/'paperx-mic-starts').open('a') as log: log.write(f'{os.getpid()}\n')
os.write(fd, b'RE'); os.write(fd, b'ADY\n')
if not live: signal.pause()
for command in sys.stdin:
    verb, seq, value = command.strip().split(maxsplit=2)
    assert verb in ('HACK', 'FPS', 'SCALE', 'TRANSITION', 'FX')
    with (root/'paperx-control').open('a') as log: log.write(command)
    if seq != '1' and (root/'stall-rollback').exists(): continue
    if verb == 'FX':
        (root/'paperx-live-fx').write_text(value)
        if (root/'stall-fx').exists(): continue
    if verb == 'TRANSITION' and (root/'legacy-transition').exists():
        os.write(fd, f'ERR {seq} UnknownCommand\n'.encode())
    elif verb in ('FPS', 'SCALE') and (root/'legacy-tuning').exists():
        os.write(fd, f'ERR {seq} UnknownCommand\n'.encode())
    elif verb == 'SCALE' and (root/'reject-scale').exists():
        os.write(fd, f'ERR {seq} WarmupTimeout\n'.encode())
    elif verb == 'HACK' and value == 'bad':
        os.write(fd, f'ERR {seq} UnknownHack\n'.encode())
    elif verb == 'HACK' and value == 'wrong-sequence':
        os.write(fd, b'OK 777\n')
    elif verb == 'HACK' and value == 'invalid-reply':
        os.write(fd, b'ERR 4 \n')
    else:
        os.write(fd, f'OK {seq}\n'.encode())
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round9_launch_omits_defaults_and_never_combines_sources() {
        use papertoy_profile_store::AudioMode;
        let mut p = fixture("glmatrix");
        assert_eq!(
            args(&p).unwrap(),
            [
                "--hack",
                "glmatrix",
                "--fps",
                "30",
                "--render-scale",
                "0.75"
            ]
        );
        let change = |p: &mut ConfirmedProfile, mode, app: Option<&str>, clock| {
            let Engine::PaperX { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.audio_mode = mode;
            settings.audio_app = app.map(str::to_owned);
            settings.beat_clock.enabled = clock;
            settings.beat_glow = 0.5;
        };
        change(&mut p, AudioMode::Off, None, true);
        assert!(
            args(&p)
                .unwrap()
                .ends_with(&["--beat-clock".into(), "41920".into()])
        );
        change(&mut p, AudioMode::Microphone, None, true);
        assert!(args(&p).is_err());
        change(&mut p, AudioMode::Microphone, None, false);
        assert!(args(&p).unwrap().ends_with(&[
            "--audio".into(),
            "--audio-source".into(),
            "mic".into()
        ]));
        change(&mut p, AudioMode::SystemPlayback, Some("Player"), false);
        assert!(args(&p).unwrap().ends_with(&[
            "--audio".into(),
            "--audio-app".into(),
            "Player".into()
        ]));
        assert_eq!(
            style(&p.engine).unwrap(),
            ["--hack", "glmatrix", "--beat-glow", "0.5"]
        );
    }

    #[test]
    fn effects_update_in_place_but_audio_route_changes_require_a_new_child() {
        use papertoy_profile_store::AudioMode;
        let root = tempfile::tempdir().unwrap();
        let mut base = fixture("glmatrix");
        let Engine::PaperX { settings } = &mut base.engine else {
            unreachable!()
        };
        settings.audio_mode = AudioMode::SystemPlayback;
        settings.audio_app = Some("Player".into());
        std::fs::write(root.path().join("allow-audio"), "").unwrap();
        let mut renderer = PaperXRenderer::start(
            &mock_binary(root.path()),
            &base,
            &AtomicBool::new(false),
            || Ok(()),
            false,
        )
        .unwrap()
        .unwrap();
        let original_pid = renderer.native.pid();
        let mut effects = base.clone();
        let Engine::PaperX { settings } = &mut effects.engine else {
            unreachable!()
        };
        settings.beat_pulse = 0.25;
        settings.beat_glow = 0.5;
        settings.vignette = 0.75;
        renderer.update(&base, &effects, || Ok(())).unwrap();
        renderer.update(&effects, &base, || Ok(())).unwrap();
        assert_eq!(renderer.native.pid(), original_pid);
        assert_eq!(
            std::fs::read_to_string(root.path().join("paperx-control")).unwrap(),
            "FX 1 pulse=0.25 glow=0.5 vignette=0.75\nFX 2 pulse=0 glow=0 vignette=0\n"
        );
        let Engine::PaperX { settings } = &mut effects.engine else {
            unreachable!()
        };
        settings.audio_app = Some("Different player".into());
        assert!(!renderer.can_update(&base, &effects));
        let Engine::PaperX { settings } = &mut effects.engine else {
            unreachable!()
        };
        settings.audio_mode = AudioMode::Microphone;
        settings.audio_app = None;
        assert!(!renderer.can_update(&base, &effects));
    }

    #[test]
    fn catalog_validates_trims_sorts_and_deduplicates() {
        let hacks = parse_catalog(b" zoom\tZoom \tA description \r\n\tEmpty\tBad\n../hack\tBad\tBad\n-flag\tBad\tBad\nwrong id\tBad\tBad\nmalformed\nalpha\tAlpha\tFirst\nalpha\tDuplicate\tSecond\nno-label\t \tbad\nutf\tBad\xff\tInvalid\ncontrols\tBad\tbad\x01\n");
        assert_eq!(
            hacks.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            ["alpha", "zoom"]
        );
        assert_eq!(
            (&*hacks[0].label, &*hacks[0].description),
            ("Alpha", "First")
        );
        assert_eq!(
            (&*hacks[1].label, &*hacks[1].description),
            ("Zoom", "A description")
        );
    }

    #[test]
    fn catalog_reads_rich_categories_and_falls_back_to_legacy() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("catalog");
        let py = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        std::fs::write(
            &bin,
            format!(
                "{py}\n{}",
                r#"
import pathlib, sys
if sys.argv[1] == '--list-hacks-json':
    if pathlib.Path(__file__).with_name('legacy').exists(): sys.exit(2)
    print('[{"id":"glmatrix","label":"Matrix","description":"GL","category":"gl"},'
          '{"id":"bsod","label":"BSOD","description":"2D","category":"2d"},'
          '{"id":"-unsafe","label":"Unsafe","description":"Bad","category":"2d"}]')
else:
    assert sys.argv[1] == '--list-hacks'
    print('old\tOld\tLegacy')
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stop = AtomicBool::new(false);
        let hacks = catalog(&bin, &stop).unwrap();
        assert_eq!(
            hacks
                .iter()
                .map(|h| (&*h.id, h.category))
                .collect::<Vec<_>>(),
            [
                ("bsod", Some(PaperXCategory::Only2d)),
                ("glmatrix", Some(PaperXCategory::OnlyGl))
            ]
        );
        std::fs::write(root.path().join("legacy"), "").unwrap();
        assert_eq!(catalog(&bin, &stop).unwrap()[0].category, None);
    }

    #[test]
    fn rotating_starts_with_readiness_not_live_control_and_keeps_other_paths_fixed() {
        let root = tempfile::tempdir().unwrap();
        let bin = mock_binary(root.path());
        let mut profile = fixture("bsod");
        for (rotation, flags) in [
            (
                PaperXRotation::IntervalSeconds(5),
                vec!["--cycle-seconds", "5"],
            ),
            (
                PaperXRotation::BeatBars {
                    bars: 2,
                    port: 41925,
                },
                vec!["--beat-clock", "41925", "--cycle-bars", "2"],
            ),
        ] {
            let Engine::PaperX { settings } = &mut profile.engine else {
                unreachable!()
            };
            settings.rotation = rotation;
            settings.category = PaperXCategory::Only2d;
            settings.excluded_hacks = vec!["xmatrix".into(), "ant".into()];
            let renderer =
                PaperXRenderer::start(&bin, &profile, &AtomicBool::new(false), || Ok(()), false)
                    .unwrap()
                    .unwrap();
            assert!(!renderer.native.has_control());
            let parsed = std::fs::read_to_string(root.path().join("paperx-args")).unwrap();
            let args: Vec<_> = parsed.lines().take_while(|a| *a != "--status-fd").collect();
            assert_eq!(
                &args[..9],
                &[
                    "--random-hack",
                    "--category",
                    "2d",
                    "--exclude-hacks",
                    "xmatrix,ant",
                    "--fps",
                    "30",
                    "--render-scale",
                    "0.75",
                ]
            );
            assert_eq!(&args[9..], flags);
            assert_eq!(
                screensaver_args(&profile.engine).unwrap(),
                screensaver_args(&fixture("bsod").engine).unwrap()
            );
        }
    }

    #[test]
    fn wallpaper_and_screensaver_generate_only_literal_silent_flags() {
        let mut p = fixture("glmatrix");
        assert_eq!(
            args(&p).unwrap(),
            [
                "--hack",
                "glmatrix",
                "--fps",
                "30",
                "--render-scale",
                "0.75"
            ]
        );
        p.selected_output = DisplayTarget::Named("DP-2".into());
        assert!(
            args(&p)
                .unwrap()
                .ends_with(&["--output".into(), "DP-2".into()])
        );
        assert_eq!(
            screensaver_args(&p.engine).unwrap(),
            [
                "--screensaver",
                "--dismiss-on-input",
                "--hack",
                "glmatrix",
                "--fps",
                "30",
                "--render-scale",
                "0.75"
            ]
        );
        p.selected_output = DisplayTarget::Named("DP-1,DP-2".into());
        assert!(args(&p).is_err());
        assert!(args(&fixture("x\nHACK 2 bsod")).is_err());
    }

    #[test]
    fn transition_duration_is_live_and_wallpaper_only_except_screensaver() {
        let root = tempfile::tempdir().unwrap();
        let bin = mock_binary(root.path());
        let old = fixture("bsod");
        let mut p = old.clone();
        let Engine::PaperX { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.transition_ms = 2000;
        assert!(
            args(&p)
                .unwrap()
                .ends_with(&["--transition-ms".into(), "2000".into()])
        );
        assert!(
            screensaver_args(&p.engine)
                .unwrap()
                .ends_with(&["--transition-ms".into(), "2000".into()])
        );
        assert_eq!(style(&p.engine).unwrap(), ["--hack", "bsod"]);
        assert_eq!(scene_export_style(&p.engine).unwrap(), ["--hack", "bsod"]);
        let mut renderer =
            PaperXRenderer::start(&bin, &p, &AtomicBool::new(false), || Ok(()), false)
                .unwrap()
                .unwrap();
        let pid = renderer.native.pid();
        renderer.update(&p, &old, || Ok(())).unwrap();
        renderer.update(&old, &p, || Ok(())).unwrap();
        assert_eq!(renderer.native.pid(), pid);
        assert_eq!(
            std::fs::read_to_string(root.path().join("paperx-control")).unwrap(),
            "TRANSITION 1 0\nTRANSITION 2 2000\n"
        );
        let Engine::PaperX { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.hack = "xmatrix".into();
        assert!(!renderer.can_update(&old, &p));
    }

    #[test]
    fn hack_control_matches_sequence_and_validates_ack_and_error_lines() {
        let root = tempfile::tempdir().unwrap();
        let p = fixture("glmatrix");
        let mut r = PaperXRenderer::start(
            &mock_binary(root.path()),
            &p,
            &AtomicBool::new(false),
            || Ok(()),
            false,
        )
        .unwrap()
        .unwrap();
        assert!(r.can_update(&p, &fixture("bsod")));
        let mut different_rate = fixture("bsod");
        let Engine::PaperX { settings } = &mut different_rate.engine else {
            unreachable!()
        };
        settings.fps = 10;
        // Changing both hack and FPS still restarts instead of chaining HACK + FPS.
        assert!(!r.can_update(&p, &different_rate));
        // Changing only FPS or render_scale on the same hack uses live control.
        let mut same_hack_fps = fixture("glmatrix");
        let Engine::PaperX { settings } = &mut same_hack_fps.engine else {
            unreachable!()
        };
        settings.fps = 15;
        assert!(r.can_update(&p, &same_hack_fps));
        r.update(&p, &fixture("bsod"), || Ok(())).unwrap();
        for (hack, reason) in [
            ("bad", "UnknownHack"),
            ("wrong-sequence", "Unexpected"),
            ("invalid-reply", "Invalid renderer control rejection"),
        ] {
            let error = r.update(&p, &fixture(hack), || Ok(())).unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
        }
        r.update(&p, &same_hack_fps, || Ok(())).unwrap();
        let mut same_hack_scale = same_hack_fps.clone();
        let Engine::PaperX { settings } = &mut same_hack_scale.engine else {
            unreachable!()
        };
        settings.render_scale = 0.5.into();
        assert!(r.can_update(&same_hack_fps, &same_hack_scale));
        r.update(&same_hack_fps, &same_hack_scale, || Ok(()))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("paperx-control")).unwrap(),
            "HACK 1 bsod\nHACK 2 bad\nHACK 3 wrong-sequence\nHACK 4 invalid-reply\nFPS 5 15\nSCALE 6 0.5\n"
        );
        // Legacy paperx replying ERR <seq> UnknownCommand triggers restart fallback (not kept_previous).
        std::fs::write(root.path().join("legacy-tuning"), "").unwrap();
        let legacy_err = r.update(&same_hack_scale, &p, || Ok(())).unwrap_err();
        assert_eq!(legacy_err.kind(), io::ErrorKind::Unsupported);
        assert!(!kept_previous(&legacy_err));
        let pid = r.native.pid();
        drop(r);
        assert!(!Path::new("/proc").join(pid.to_string()).exists());
    }

    #[test]
    fn old_paperx_restarts_at_most_once_without_control_flag() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("legacy"), "").unwrap();
        let p = fixture("glmatrix");
        let r = PaperXRenderer::start(
            &mock_binary(root.path()),
            &p,
            &AtomicBool::new(false),
            || Ok(()),
            false,
        )
        .unwrap()
        .unwrap();
        let rejected = std::fs::read_to_string(root.path().join("legacy-pid")).unwrap();
        assert!(!Path::new("/proc").join(rejected).exists());
        assert!(!r.can_update(&p, &fixture("bsod")));
    }

    #[test]
    fn microphone_launch_refuses_to_spawn_without_confirmation() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("allow-audio"), "").unwrap();
        let mut profile = fixture("glmatrix");
        let Engine::PaperX { settings } = &mut profile.engine else {
            unreachable!()
        };
        settings.audio_mode = papertoy_profile_store::AudioMode::Microphone;
        let result = PaperXRenderer::start(
            &mock_binary(root.path()),
            &profile,
            &AtomicBool::new(false),
            || Ok(()),
            false,
        );
        assert!(matches!(result, Err(e) if e.to_string().contains("new confirmation")));
        assert!(!root.path().join("paperx-mic-starts").exists());
    }
}
