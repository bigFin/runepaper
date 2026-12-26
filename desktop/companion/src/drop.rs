// SPDX-License-Identifier: GPL-3.0-only
//! Optional external paperdrop adapter. Only an authorized live launch can
//! receive audio flags; still exports use synthetic beats in a headless EGL context.
use crate::native::NativeRenderer;
use papertoy_profile_store::{
    AudioMode, ConfirmedProfile, DisplayTarget, DropBlend, DropCycle, DropPreset, DropSettings,
    Engine, validate_bundled_preset,
};
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub struct MashupExport {
    pub bin: PathBuf,
    pub profile: PathBuf,
    pub preset: DropPreset,
    pub deadline: Instant,
}

impl MashupExport {
    pub fn run(self, cancelled: &AtomicBool) -> Result<String, String> {
        let export = || -> io::Result<String> {
            DropSettings {
                preset: self.preset.clone(),
                ..Default::default()
            }
            .validate()
            .map_err(io::Error::other)?;
            let (name, args) = match &self.preset {
                DropPreset::Mashup { seed, dir } => {
                    let mut args = vec!["--mashup-seed".into(), seed.to_string()];
                    if let Some(dir) = dir {
                        args.extend(["--mashup-dir".into(), dir.clone()]);
                    }
                    (format!("mashup-{seed}.milk"), args)
                }
                preset @ DropPreset::MashupSlots { .. } => {
                    let mut hash = blake3::Hasher::new();
                    for name in preset.mashup_slots().unwrap() {
                        hash.update(name.as_bytes());
                        hash.update(b"\0");
                    }
                    (
                        format!("mashup-dna-{}.milk", &hash.finalize().to_hex()[..12]),
                        slot_args(&self.bin, preset)?.into(),
                    )
                }
                _ => return Err(io::Error::other("Choose a mashup first")),
            };
            export_preset(
                &self.bin,
                &self.profile,
                "mashups",
                &name,
                "--export-mashup",
                &args,
                self.deadline,
                cancelled,
            )
        };
        export().map_err(|e| format!("Could not export mashup: {e}."))
    }
}

pub struct Milk2Export {
    pub bin: PathBuf,
    pub profile: PathBuf,
    pub settings: DropSettings,
    pub deadline: Instant,
}

impl Milk2Export {
    pub fn run(self, cancelled: &AtomicBool) -> Result<String, String> {
        let export = || -> io::Result<String> {
            self.settings.validate().map_err(io::Error::other)?;
            if !self.settings.can_export_milk2() {
                return Err(io::Error::other("Select both decks or a .milk2 file"));
            }
            // Selector and blend intent only. No render, audio, clock or cycle options.
            let args = deck_args(&self.settings, Some(&self.bin))?;
            let mut hash = blake3::Hasher::new();
            for arg in &args {
                hash.update(arg.as_bytes());
                hash.update(b"\0");
            }
            let name = format!("double-preset-{}.milk2", &hash.finalize().to_hex()[..12]);
            export_preset(
                &self.bin,
                &self.profile,
                "double-presets",
                &name,
                "--export-milk2",
                &args,
                self.deadline,
                cancelled,
            )
        };
        export().map_err(|e| format!("Could not export .milk2: {e}."))
    }
}

fn export_preset(
    bin: &Path,
    profile: &Path,
    subfolder: &str,
    name: &str,
    flag: &str,
    args: &[String],
    deadline: Instant,
    cancelled: &AtomicBool,
) -> io::Result<String> {
    if Instant::now() >= deadline || cancelled.load(Ordering::Acquire) {
        return Err(io::Error::other(
            "Export expired or was canceled before it started",
        ));
    }
    crate::controller::private_dir(profile)?;
    let folder = profile.join(subfolder);
    crate::controller::private_dir(&folder)?;
    let dest = folder.join(name);
    if dest.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{name} already exists"),
        ));
    }
    let staging = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(&folder)?;
    let staged = staging.path().join(name);
    let mut command = Command::new(bin);
    crate::native::headless(&mut command);
    command.arg(flag).arg(&staged).args(args);
    let reply = crate::validator::bounded(command, &[], deadline, 0, Some(cancelled))?;
    if !reply.status.success() {
        return Err(io::Error::other(format!(
            "paperdrop exited with {}. A recent paperdrop is required",
            reply.status
        )));
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Export canceled",
        ));
    }
    let meta = fs::symlink_metadata(&staged)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(io::Error::other(
            "paperdrop did not produce a regular preset file",
        ));
    }
    // Publish complete bytes without replacing a preset or following a link.
    fs::hard_link(staged, dest)?;
    Ok(format!("Exported {name}"))
}

#[cfg(test)]
#[test]
fn mashup_export_is_bounded_atomic_and_refuses_overwrites() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("mock");
    let pid = tmp.path().join("pid");
    let python = include_str!("controller/mock_renderer.py")
        .lines()
        .next()
        .unwrap();
    fs::write(
        &bin,
        format!(
            r#"{python}
import os, pathlib, signal, sys
assert sys.argv[1] == '--export-mashup' and sys.argv[3] == '--mashup-seed'
assert sys.argv[5:] == ['--mashup-dir', '/mock presets']
assert 'WAYLAND_DISPLAY' not in os.environ and os.environ['PIPEWIRE_RUNTIME_DIR'] == '/dev/null'
pathlib.Path({pid:?}).write_text(str(os.getpid()))
pathlib.Path(sys.argv[2]).write_text('[preset00]\nfDecay=0.95\n')
if sys.argv[4] == '2':
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.pause()
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let profile = tmp.path().join("profile");
    let request = |seed, millis| MashupExport {
        bin: bin.clone(),
        profile: profile.clone(),
        preset: DropPreset::Mashup {
            seed,
            dir: Some("/mock presets".into()),
        },
        deadline: Instant::now() + Duration::from_millis(millis),
    };
    let stop = AtomicBool::new(false);
    assert_eq!(
        request(1, 3000).run(&stop).unwrap(),
        "Exported mashup-1.milk"
    );
    assert!(
        request(1, 3000)
            .run(&stop)
            .unwrap_err()
            .contains("already exists")
    );
    assert_eq!(
        fs::read_to_string(profile.join("mashups/mashup-1.milk")).unwrap(),
        "[preset00]\nfDecay=0.95\n"
    );
    assert!(
        request(2, 500)
            .run(&stop)
            .unwrap_err()
            .contains("timed out")
    );
    assert!(
        !Path::new("/proc")
            .join(fs::read_to_string(&pid).unwrap())
            .exists()
    );
    assert_eq!(fs::read_dir(profile.join("mashups")).unwrap().count(), 1);
    stop.store(true, Ordering::Release);
    assert!(request(3, 500).run(&stop).is_err());
    assert!(!profile.join("launcher.toml").exists());
}

pub const MISSING: &str = "MilkDrop needs the external paperdrop executable. Install it or configure --drop-renderer, then reopen RunePaper.";
pub const BLENDS: [DropBlend; 14] = [
    DropBlend::Mix,
    DropBlend::Add,
    DropBlend::Screen,
    DropBlend::Multiply,
    DropBlend::Difference,
    DropBlend::LumaKey,
    DropBlend::Wipe,
    DropBlend::RadialSplit,
    DropBlend::BeatCrossfade,
    DropBlend::SpiralWipe,
    DropBlend::LumaMask,
    DropBlend::KaleidoMerge,
    DropBlend::WaveWipe,
    DropBlend::RingBurst,
];
pub const KALEIDOSCOPES: [u8; 4] = [1, 2, 4, 6];

pub fn discover(
    cli: Option<PathBuf>,
    env: Option<PathBuf>,
    path: Option<&OsStr>,
) -> Option<PathBuf> {
    crate::native::discover("paperdrop", cli, env, path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    Ambient,
    Geometric,
    Psychedelic,
    Cyber,
    Organic,
    Minimal,
}

impl Mood {
    pub const CHOICES: [(&str, Self); 6] = [
        ("Ambient", Self::Ambient),
        ("Geometric", Self::Geometric),
        ("Psychedelic", Self::Psychedelic),
        ("Cyber", Self::Cyber),
        ("Organic", Self::Organic),
        ("Minimal", Self::Minimal),
    ];
}

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Starter {
    index: usize,
    pub name: String,
    pub mood: Option<Mood>,
}

/// Run on a worker, never during layout or Settings initialization. The
/// optional JSON probe and plain-text fallback share the same deadline.
pub fn list_bundled_presets(bin: &Path, stop: &AtomicBool) -> Vec<Starter> {
    let deadline = Instant::now() + Duration::from_secs(2);
    if let Some(bytes) = list_presets(bin, "--list-bundled-presets-json", stop, deadline)
        && let Ok(mut entries) = serde_json::from_slice::<Vec<Starter>>(&bytes)
    {
        entries.sort_by_key(|entry| entry.index);
        let mut seen = std::collections::BTreeSet::new();
        entries.retain(|entry| {
            validate_bundled_preset(&entry.name).is_ok() && seen.insert(entry.name.clone())
        });
        if !entries.is_empty() {
            return entries;
        }
    }
    let Some(bytes) = list_presets(bin, "--list-bundled-presets", stop, deadline) else {
        return Vec::new();
    };
    let mut names: Vec<_> = bytes
        .split(|&b| b == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
        .filter(|name| validate_bundled_preset(name).is_ok())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .enumerate()
        .map(|(index, name)| Starter {
            index,
            name: name.into(),
            mood: None,
        })
        .collect()
}

fn list_presets(bin: &Path, flag: &str, stop: &AtomicBool, deadline: Instant) -> Option<Vec<u8>> {
    const LIMIT: usize = 64 * 1024;
    if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
        return None;
    }
    let mut cmd = Command::new(bin);
    crate::native::headless(&mut cmd);
    cmd.arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let result = (|| -> io::Result<Vec<u8>> {
        let mut stdout = child.stdout.take().expect("piped stdout");
        crate::validator::nonblocking(&stdout)?;
        let mut bytes = Vec::new();
        let mut buf = [0; 4096];
        let mut eof = false;
        while Instant::now() < deadline {
            if stop.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if !eof {
                match stdout.read(&mut buf) {
                    Ok(0) => eof = true,
                    Ok(n) if bytes.len() + n <= LIMIT => {
                        bytes.extend_from_slice(&buf[..n]);
                        continue;
                    }
                    Ok(_) => return Err(io::Error::other("Bundled preset list is too large")),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                    Err(e) => return Err(e),
                }
            }
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(io::Error::other("Bundled preset list unavailable"));
                }
                if eof {
                    return Ok(bytes);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(io::ErrorKind::TimedOut.into())
    })();
    let Ok(bytes) = result else {
        // SIGKILL directly: a discovery command gets no shutdown grace period.
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    Some(bytes)
}

pub(crate) fn blend_name(mode: DropBlend) -> &'static str {
    match mode {
        DropBlend::Mix => "mix",
        DropBlend::Add => "add",
        DropBlend::Screen => "screen",
        DropBlend::Multiply => "multiply",
        DropBlend::Difference => "difference",
        DropBlend::LumaKey => "luma-key",
        DropBlend::Wipe => "wipe",
        DropBlend::RadialSplit => "radial-split",
        DropBlend::BeatCrossfade => "beat-crossfade",
        DropBlend::SpiralWipe => "spiral-wipe",
        DropBlend::LumaMask => "luma-mask",
        DropBlend::KaleidoMerge => "kaleido-merge",
        DropBlend::WaveWipe => "wave-wipe",
        DropBlend::RingBurst => "ring-burst",
    }
}

pub fn settings(engine: &Engine) -> io::Result<&DropSettings> {
    match engine {
        Engine::Drop { settings } => Ok(settings),
        _ => Err(io::Error::other("Expected MilkDrop")),
    }
}

// Literal paths used for Deck A, and whether the renderer expects a directory.
fn external_deck_a(preset: &DropPreset) -> Option<(&'static str, &str, bool)> {
    match preset {
        DropPreset::Bundled {}
        | DropPreset::BundledPreset { .. }
        | DropPreset::MashupSlots { .. }
        | DropPreset::Mashup { dir: None, .. } => None,
        DropPreset::File { path } => Some(("--preset", path.as_str(), false)),
        DropPreset::Milk2 { path, .. } => Some(("--milk2", path.as_str(), false)),
        DropPreset::Directory { path } => Some(("--preset-dir", path.as_str(), true)),
        DropPreset::Mashup { dir: Some(dir), .. } => Some(("--mashup-dir", dir.as_str(), true)),
    }
}

fn external_presets(s: &DropSettings) -> impl Iterator<Item = (&str, bool)> {
    external_deck_a(&s.preset)
        .into_iter()
        .map(|(_, path, is_dir)| (path, is_dir))
        .chain(s.deck_b.as_deref().map(|path| (path, false)))
}

pub fn has_external_presets(s: &DropSettings) -> bool {
    external_presets(s).next().is_some()
}

// Only the preflight worker touches these paths. The renderer still validates
// on open, since a path can change after this check. Preview uses the bounded
// renderer subprocess directly, not a filesystem call in the preview worker.
pub fn preflight(
    s: &DropSettings,
    cancelled: &AtomicBool,
    mut metadata: impl FnMut(&Path) -> io::Result<std::fs::Metadata>,
) -> io::Result<()> {
    for (path, is_dir) in external_presets(s) {
        if cancelled.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Preset check cancelled",
            ));
        }
        let meta = metadata(Path::new(path))
            .map_err(|e| io::Error::other(format!("Cannot read {path}: {e}")))?;
        if !(if is_dir {
            meta.is_dir()
        } else {
            meta.is_file()
        }) {
            return Err(io::Error::other(format!("Invalid preset location: {path}")));
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn style(engine: &Engine) -> io::Result<Vec<String>> {
    style_for(engine, false, None)
}

pub fn style_at(bin: &Path, engine: &Engine) -> io::Result<Vec<String>> {
    style_for(engine, false, Some(bin))
}

fn style_for(engine: &Engine, wallpaper: bool, bin: Option<&Path>) -> io::Result<Vec<String>> {
    let s = settings(engine)?;
    s.validate().map_err(io::Error::other)?;
    let mut args = deck_args(s, bin)?;
    args.extend([
        "--kaleidoscope".into(),
        s.kaleidoscope.to_string(),
        "--hue-shift".into(),
        s.hue_shift.to_string(),
        "--saturation".into(),
        s.saturation.to_string(),
        "--brightness".into(),
        s.brightness.to_string(),
    ]);
    if s.speed != 1.0 {
        args.extend(["--speed".into(), s.speed.to_string()]);
    }
    if wallpaper && !s.hardcut.is_off() {
        args.extend(["--hardcut".into(), s.hardcut.as_str().into()]);
    }
    // Explicit cycling is live only and cannot be combined with preset-duration.
    match (wallpaper, s.cycle) {
        (true, DropCycle::Seconds(n)) => args.extend(["--cycle-seconds".into(), n.to_string()]),
        (true, DropCycle::Bars(n)) => args.extend(["--cycle-bars".into(), n.to_string()]),
        _ if !matches!(s.preset, DropPreset::Milk2 { .. }) => {
            args.extend(["--preset-duration".into(), s.preset_duration.to_string()]);
        }
        _ => (),
    }
    args.extend(["--beat-sensitivity".into(), s.beat_sensitivity.to_string()]);
    if f64::from(s.bloom) > 0.0 {
        args.extend(["--bloom".into(), s.bloom.to_string()]);
    }
    for (flag, value) in [("--vignette", s.vignette), ("--chromatic", s.chromatic)] {
        if f64::from(value) > 0.0 {
            args.extend([flag.into(), value.to_string()]);
        }
    }
    if !s.mirror.is_off() {
        args.extend(["--mirror".into(), s.mirror.as_str().into()]);
    }
    Ok(args)
}

fn slot_args(bin: &Path, preset: &DropPreset) -> io::Result<[String; 2]> {
    let cwd = std::env::current_dir()?;
    let catalog = if let Some(path) = std::env::var_os("PAPERDROP_PRESETS_DIR") {
        if path.is_empty() {
            return Err(io::Error::other("PAPERDROP_PRESETS_DIR is empty"));
        }
        cwd.join(path)
    } else {
        let exe = bin.canonicalize()?;
        let installed = exe
            .parent()
            .unwrap_or(&cwd)
            .join("../share/paperdrop/presets");
        if installed.is_dir() {
            installed
        } else {
            cwd.join("presets")
        }
    }
    .canonicalize()?;
    let mut paths = Vec::with_capacity(4);
    for name in preset.mashup_slots().unwrap() {
        let path = catalog.join(name);
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err(io::Error::other(format!(
                "Bundled mashup preset not found: {name}"
            )));
        }
        let path = path
            .to_str()
            .filter(|path| !path.contains(','))
            .ok_or_else(|| {
                io::Error::other("The PaperDrop preset catalog path must be UTF-8 without commas")
            })?;
        paths.push(path.to_owned());
    }
    Ok(["--mashup".into(), paths.join(",")])
}

fn deck_args(s: &DropSettings, bin: Option<&Path>) -> io::Result<Vec<String>> {
    let mut args = Vec::new();
    if let Some((flag, path, _)) = external_deck_a(&s.preset) {
        args.extend([flag.to_owned(), path.to_owned()]);
    }
    match &s.preset {
        DropPreset::BundledPreset { name } => {
            args.extend(["--bundled-preset".into(), name.clone()])
        }
        DropPreset::Mashup { seed, .. } => args.extend(["--mashup-seed".into(), seed.to_string()]),
        preset @ DropPreset::MashupSlots { .. } => args.extend(slot_args(
            bin.ok_or_else(|| io::Error::other("Mashup DNA needs a PaperDrop installation"))?,
            preset,
        )?),
        _ => (),
    }
    if let Some(name) = &s.deck_b_bundled {
        args.extend(["--deck-b-bundled".into(), name.clone()]);
    } else if let Some(path) = &s.deck_b {
        args.extend(["--deck-b".into(), path.clone()]);
    }
    let (blend, weight) = match s.preset {
        DropPreset::Milk2 {
            override_blend,
            override_weight,
            ..
        } => (override_blend, override_weight),
        _ => (true, true),
    };
    if blend {
        args.extend(["--blend-mode".into(), blend_name(s.blend_mode).into()]);
    }
    if weight {
        args.extend(["--blend-weight".into(), s.blend_weight.to_string()]);
    }
    Ok(args)
}

#[cfg(test)]
pub fn args(profile: &ConfirmedProfile, microphone_confirmed: bool) -> io::Result<Vec<String>> {
    launch_args(profile, microphone_confirmed, None)
}

pub fn args_at(
    bin: &Path,
    profile: &ConfirmedProfile,
    microphone_confirmed: bool,
) -> io::Result<Vec<String>> {
    launch_args(profile, microphone_confirmed, Some(bin))
}

fn launch_args(
    profile: &ConfirmedProfile,
    microphone_confirmed: bool,
    bin: Option<&Path>,
) -> io::Result<Vec<String>> {
    profile.validate().map_err(io::Error::other)?;
    let mut args = style_for(&profile.engine, true, bin)?;
    if let DisplayTarget::Named(name) = &profile.selected_output {
        if !crate::wire::valid_output(name) {
            return Err(io::Error::other("Expected one literal output name"));
        }
        args.extend(["--output".into(), name.clone()]);
    }
    if let Some(fps) = profile.render.fps_cap {
        args.extend(["--fps".into(), fps.to_string()]);
    }
    let source = match settings(&profile.engine)?.audio {
        AudioMode::Off => None,
        AudioMode::SystemPlayback => Some("desktop"),
        AudioMode::Microphone if microphone_confirmed => Some("mic"),
        _ => return Err(io::Error::other("Microphone needs a new confirmation")),
    };
    if let Some(source) = source {
        args.push("--audio".into());
        if let Some(app) = profile.engine.audio_app() {
            args.extend(["--audio-app".into(), app.to_owned()]);
        } else {
            args.extend(["--audio-source".into(), source.into()]);
        }
    }
    if let Some(port) = settings(&profile.engine)?.beat_clock.active_port() {
        args.extend(["--beat-clock".into(), port.to_string()]);
    }
    Ok(args)
}

pub struct DropRenderer {
    pub native: NativeRenderer,
    pub audio: AudioMode,
    sequence: u64,
    transient: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveAction {
    Next,
    Prev,
    RandomizeColor(u64),
    UndoColor,
    Remash(u64),
    UndoPreset,
}

impl LiveAction {
    fn command(self) -> (&'static str, Option<u64>, &'static str) {
        match self {
            Self::Next => ("NEXT", None, "Switched to the next preset."),
            Self::Prev => ("PREV", None, "Switched to the previous preset."),
            Self::RandomizeColor(seed) => ("COLOR_ROLL", Some(seed), "Randomized live color."),
            Self::UndoColor => ("COLOR_UNDO", None, "Undid the last live color change."),
            Self::Remash(seed) => ("MASHUP", Some(seed), "Remashed the live preset."),
            Self::UndoPreset => ("UNDO", None, "Undid the last live preset change."),
        }
    }
}

fn fx(s: &DropSettings) -> String {
    let prefix = if matches!(s.preset, DropPreset::Milk2 { .. }) {
        // .milk2 supplies its own blend. An unrelated FX edit must not replace it.
        String::new()
    } else {
        format!(
            "blend={} weight={} ",
            blend_name(s.blend_mode),
            s.blend_weight
        )
    };
    format!(
        "{prefix}kaleido={} mirror={} bloom={} vignette={} chromatic={} hue={} sat={} bright={} beat={}",
        s.kaleidoscope,
        s.mirror.as_str(),
        s.bloom,
        s.vignette,
        s.chromatic,
        s.hue_shift,
        s.saturation,
        s.brightness,
        s.beat_sensitivity
    )
}

impl DropRenderer {
    pub fn performance_knobs(
        &mut self,
        knobs: crate::performance::Knobs,
        guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        use crate::performance::Knob;
        use std::fmt::Write;
        self.sequence = self.sequence.wrapping_add(1);
        let seq = self.sequence;
        let mut line = format!("FX {seq}");
        for (knob, value) in knobs {
            let key = match knob {
                Knob::Weight => "weight",
                Knob::Bloom => "bloom",
                Knob::DropSpeed => "speed",
                Knob::Kaleido => "kaleido",
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            };
            write!(line, " {key}={value}").unwrap();
        }
        line.push('\n');
        let result =
            self.native
                .control(&line, seq, Instant::now() + Duration::from_secs(2), guard);
        if result
            .as_ref()
            .map_or_else(|e| crate::native::rejection_reason(e).is_none(), |_| true)
        {
            self.transient = true;
        }
        result
    }
    pub fn start(
        bin: &Path,
        profile: &ConfirmedProfile,
        stop: &AtomicBool,
        guard: impl FnMut() -> io::Result<()>,
        microphone_confirmed: bool,
    ) -> io::Result<Option<Self>> {
        let audio = settings(&profile.engine)?.audio;
        let args = args_at(bin, profile, microphone_confirmed)?;
        let native = NativeRenderer::start_compatible(
            "MilkDrop",
            bin,
            args,
            profile.selected_output.clone(),
            stop,
            guard,
            Duration::from_secs(8),
            &[2],
            crate::native::DEFAULT_TERM_GRACE,
        )?;
        Ok(native.map(|native| Self {
            native,
            audio,
            sequence: 0,
            transient: false,
        }))
    }

    pub fn live_action(
        &mut self,
        action: LiveAction,
        guard: impl FnMut() -> io::Result<()>,
    ) -> Result<String, String> {
        if !self.native.has_control() {
            return Err("This PaperDrop version does not support live controls.".into());
        }
        self.sequence = self.sequence.wrapping_add(1);
        let seq = self.sequence;
        let (verb, seed, success) = action.command();
        let line = match seed {
            Some(seed) => format!("{verb} {seq} {seed}\n"),
            None => format!("{verb} {seq}\n"),
        };
        match self
            .native
            .control(&line, seq, Instant::now() + Duration::from_secs(2), guard)
        {
            Ok(()) => {
                // The running state no longer stands in for the confirmed profile.
                self.transient = true;
                Ok(format!(
                    "{success} Saved wallpaper and Scenes are unchanged."
                ))
            }
            Err(e) => match crate::native::rejection_reason(&e) {
                Some("NoColorUndo") => Err("There is no live color change to undo.".into()),
                Some("NoUndo") => Err("There is no live preset change to undo.".into()),
                Some("UnknownCommand") => {
                    Err("This PaperDrop version does not support that live action.".into())
                }
                Some(_) => Err(format!("PaperDrop could not apply the live action: {e}.")),
                None => {
                    // A missing ACK does not prove that the command failed.
                    self.transient = true;
                    Err(format!("Could not confirm the PaperDrop live action: {e}."))
                }
            },
        }
    }

    pub fn is_transient(&self) -> bool {
        self.transient
    }

    pub fn can_update(&self, old: &ConfirmedProfile, new: &ConfirmedProfile) -> bool {
        if self.transient
            || !self.native.has_control()
            || old.selected_output != new.selected_output
            || old.render != new.render
        {
            return false;
        }
        let (Ok(a), Ok(b)) = (settings(&old.engine), settings(&new.engine)) else {
            return false;
        };
        a.audio == b.audio
            && a.audio_app == b.audio_app
            // Reopen the double preset to recover embedded blend defaults.
            && (!matches!(a.preset, DropPreset::Milk2 { .. })
                || (a.blend_mode == b.blend_mode && a.blend_weight == b.blend_weight))
            && a.beat_clock == b.beat_clock
            && a.cycle == b.cycle
            && ((a.deck_b == b.deck_b && a.deck_b_bundled == b.deck_b_bundled)
                || (a.deck_b.is_none()
                    && b.deck_b.is_none()
                    && a.deck_b_bundled.as_deref().is_none_or(control_name)
                    && b.deck_b_bundled.as_deref().is_none_or(control_name)))
            && a.preset_duration == b.preset_duration
            && (a.preset == b.preset
                // A running playlist keeps its startup timer and cannot be
                // restored by PRESET. Swap only between fixed starter presets.
                || matches!((&a.preset, &b.preset),
                    (DropPreset::BundledPreset { name: a }, DropPreset::BundledPreset { name: b })
                        if control_name(a) && control_name(b))
                || matches!((&a.preset, &b.preset),
                (DropPreset::Mashup { dir: a, .. }, DropPreset::Mashup { dir: b, .. }) if a == b))
    }

    // Callers keep the playback gate and the previous confirmed profile until
    // the save settles. Any failed reply leaves the running state uncertain.
    pub fn update(
        &mut self,
        old: &ConfirmedProfile,
        new: &ConfirmedProfile,
        mut guard: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.can_update(old, new) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let (old, new) = (settings(&old.engine)?, settings(&new.engine)?);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut send = |verb: &str, payload: &str| {
            self.sequence = self.sequence.wrapping_add(1);
            let seq = self.sequence;
            self.native.control(
                &format!("{verb} {seq} {payload}\n"),
                seq,
                deadline,
                &mut guard,
            )
        };
        if old.preset != new.preset {
            match &new.preset {
                DropPreset::Mashup { seed, .. } => send("MASHUP", &seed.to_string())?,
                DropPreset::BundledPreset { name } => send("PRESET", name)?,
                _ => unreachable!("checked live-control target"),
            }
        }
        if old.deck_b != new.deck_b || old.deck_b_bundled != new.deck_b_bundled {
            send("DECK_B", new.deck_b_bundled.as_deref().unwrap_or("off"))?;
        }
        let next_fx = fx(new);
        if fx(old) != next_fx {
            let mut old_with_blend = old.clone();
            old_with_blend.blend_mode = new.blend_mode;
            if fx(&old_with_blend) == next_fx
                && old.speed == new.speed
                && old.hardcut == new.hardcut
            {
                match send("BLEND", blend_name(new.blend_mode)) {
                    Ok(()) => return Ok(()),
                    Err(e) if crate::native::is_unknown_command(&e) => (),
                    Err(e) => return Err(e),
                }
            }
            // Combined FX updates stay atomic; older engines also take the
            // previous blend modes through FX when BLEND is unavailable.
            let mut payload = next_fx;
            // Older engines accept existing FX keys, but not Round 8 keys.
            // Include the new keys only when applying (or resetting) them.
            if old.speed != new.speed || old.hardcut != new.hardcut {
                use std::fmt::Write;
                write!(
                    payload,
                    " speed={} hardcut={}",
                    new.speed,
                    new.hardcut.as_str()
                )
                .unwrap();
            }
            send("FX", &payload)?;
        } else if old.speed != new.speed || old.hardcut != new.hardcut {
            send(
                "FX",
                &format!("speed={} hardcut={}", new.speed, new.hardcut.as_str()),
            )?;
        }
        Ok(())
    }
}

fn control_name(name: &str) -> bool {
    // Filenames with spaces remain valid CLI arguments, but not line tokens.
    // Leave room for the verb and decimal sequence in PaperDrop's line buffer.
    name.len() <= 4096 - 32 && !name.chars().any(char::is_whitespace)
}

#[cfg(test)]
pub fn fixture() -> ConfirmedProfile {
    ConfirmedProfile {
        engine: Engine::Drop {
            settings: DropSettings::default(),
        },
        selected_output: DisplayTarget::All,
        render: Default::default(),
        overrides: Default::default(),
    }
}

#[cfg(test)]
pub fn mock_binary(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("paperdrop");
    let python = include_str!("controller/mock_renderer.py")
        .lines()
        .next()
        .unwrap();
    fs::write(&bin, format!("{python}\n{}", r#"
import os, pathlib, select, signal, sys, time
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
if '--export-still-png' in args:
    assert all(k not in os.environ for k in ('WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'DISPLAY', 'PAPERTOY_MANAGED'))
    assert '--audio' not in args and '--audio-source' not in args and '--status-fd' not in args
    output = pathlib.Path(args[args.index('--export-still-png') + 1])
    assert args[-7:] == ['--width', '384', '--height', '216', '--frames', '20', '--test-beat']
    (root/'still-path').write_text(str(output))
    (root/'drop-preview-args').write_text('\n'.join(args))
    if (root/'stall-preview').exists():
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        output.write_bytes(b'incomplete')
        (root/'preview-pid').write_text(str(os.getpid()))
        signal.pause()
    output.write_bytes((root/'preview.png').read_bytes())
    sys.exit(0)
assert 'PAPERTOY_MANAGED' not in os.environ
assert not (root/'pid').exists() or not pathlib.Path('/proc', (root/'pid').read_text()).exists()
live = '--live-control' in args
fd = int(args[args.index('--status-fd') + 1]); assert fd >= 3
if live and (root/'older-drop').exists():
    if (root/'older-drop-slow-wrapper').exists(): time.sleep(1.05)
    os.close(fd)
    marker = root/'older-drop-rejected.tmp'
    marker.write_text(str(os.getpid()))
    marker.rename(root/'older-drop-rejected')
    if (root/'older-drop-eof-delay').exists(): time.sleep(.04)
    if (root/'older-drop-eof-stall').exists(): signal.pause()
    sys.exit(2)
(root/'drop-args').write_text('\n'.join(args))
(root/'drop-pid').write_text(str(os.getpid()))
for filename, msg in [('drop-error', b'ERROR BadPreset\n'), ('drop-invalid', b'x'*257), ('drop-wait', b'WAITING_FOR_OUTPUT\n')]:
    if (root/filename).exists():
        os.write(fd,msg)
        signal.pause()
if (root/'drop-eof').exists():
    os.close(fd)
    signal.pause()
if (root/'drop-stall').exists(): signal.pause()
os.write(fd,b'RE'); time.sleep(.02); os.write(fd,b'ADY\n')
while not (root/'drop-lose-output').exists():
    if not live:
        time.sleep(.01)
        continue
    if not select.select([sys.stdin], [], [], .01)[0]: continue
    command = sys.stdin.readline()
    if not command: break
    with (root/'drop-control').open('a') as log:
        log.write(f'{os.getpid()} {command}')
    verb, seq, *payload = command.split()
    assert verb in ('MASHUP', 'FX', 'PRESET', 'DECK_B', 'BLEND', 'COLOR_ROLL', 'COLOR_UNDO', 'UNDO')
    if verb in ('COLOR_UNDO', 'UNDO'): assert not payload
    if verb in ('MASHUP', 'COLOR_ROLL'): assert len(payload) == 1 and 0 <= int(payload[0]) <= 2**64-1
    if (root/'drop-control-stall').exists() or (seq != '1' and (root/'drop-control-stall-after-first').exists()): continue
    reject = (root/'drop-control-error').exists() or (verb in ('PRESET', 'DECK_B') and (root/'drop-legacy-commands').exists())
    if verb == 'BLEND' and (root/'drop-legacy-blend').exists():
        reply = f'ERR {seq} UnknownCommand\n'
    elif verb == 'COLOR_ROLL' and (root/'drop-legacy-commands').exists():
        reply = f'ERR {seq} UnknownCommand\n'
    elif verb in ('COLOR_UNDO', 'UNDO') and (root/'drop-no-undo').exists():
        reply = f'ERR {seq} {"NoColorUndo" if verb == "COLOR_UNDO" else "NoUndo"}\n'
    else:
        reply = f'ERR {seq} Refused\n' if reject else f'OK {seq}\n'
    os.write(fd, reply.encode())
os.write(fd,b'WAITING_FOR_OUTPUT\n')
sys.exit(0)
"#)).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    bin
}

#[cfg(test)]
mod tests {
    use super::*;
    use papertoy_profile_store::DropHardcut;

    #[test]
    fn round8_drop_args_preserve_milk2_blend_and_never_capture_in_offline_styles() {
        let mut profile = fixture();
        let Engine::Drop { settings } = &mut profile.engine else {
            unreachable!()
        };
        settings.preset = DropPreset::Milk2 {
            path: "/lost disk/my pair.milk2".into(),
            override_blend: true,
            override_weight: false,
        };
        settings.audio = AudioMode::SystemPlayback;
        settings.audio_app = Some("Music app".into());
        settings.speed = 1.5;
        let offline = style(&profile.engine).unwrap();
        assert!(
            offline
                .windows(2)
                .any(|pair| pair == ["--milk2", "/lost disk/my pair.milk2"])
        );
        assert!(
            offline
                .windows(2)
                .any(|pair| pair == ["--blend-mode", "mix"])
        );
        assert!(offline.windows(2).any(|pair| pair == ["--speed", "1.5"]));
        for invalid in [
            "--blend-weight",
            "--deck-b",
            "--audio",
            "--audio-app",
            "--hardcut",
        ] {
            assert!(!offline.iter().any(|arg| arg == invalid));
        }
        assert!(args(&profile, false).unwrap().ends_with(&[
            "--audio".into(),
            "--audio-app".into(),
            "Music app".into()
        ]));
        let Engine::Drop { settings } = &mut profile.engine else {
            unreachable!()
        };
        let seen = std::cell::Cell::new(false);
        assert!(
            preflight(settings, &AtomicBool::new(false), |path| {
                seen.set(true);
                assert_eq!(path, Path::new("/lost disk/my pair.milk2"));
                Err(io::ErrorKind::NotFound.into())
            })
            .is_err()
                && seen.get()
        );
        settings.preset = DropPreset::Bundled {};
        settings.hardcut = DropHardcut::Medium;
        assert!(
            args(&profile, false)
                .unwrap()
                .windows(2)
                .any(|pair| pair == ["--hardcut", "medium"])
        );
        assert!(
            !style(&profile.engine)
                .unwrap()
                .contains(&"--hardcut".into())
        );
        assert!(!args(&fixture(), false).unwrap().contains(&"--speed".into()));
    }

    #[test]
    fn round8_live_fx_switch_reset_and_transient_replies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = mock_binary(root);
        let stop = AtomicBool::new(false);
        let mut a = fixture();
        let Engine::Drop { settings } = &mut a.engine else {
            unreachable!()
        };
        settings.audio = AudioMode::SystemPlayback;
        settings.audio_app = Some("Old app".into());
        let mut b = a.clone();
        let Engine::Drop { settings } = &mut b.engine else {
            unreachable!()
        };
        settings.hardcut = DropHardcut::Punchy;
        settings.speed = 1.25;
        let mut child = DropRenderer::start(&bin, &a, &stop, || Ok(()), false)
            .unwrap()
            .unwrap();
        child.update(&a, &b, || Ok(())).unwrap();
        child.update(&b, &a, || Ok(())).unwrap();
        let Engine::Drop { settings } = &mut b.engine else {
            unreachable!()
        };
        settings.audio_app = Some("New app".into());
        assert!(!child.can_update(&a, &b));
        let Engine::Drop { settings } = &mut b.engine else {
            unreachable!()
        };
        settings.audio_app = None;
        assert!(!child.can_update(&a, &b));
        fs::write(root.join("drop-no-undo"), "").unwrap();
        assert!(
            child
                .live_action(LiveAction::UndoColor, || Ok(()))
                .unwrap_err()
                .contains("no live color")
        );
        assert!(
            child
                .live_action(LiveAction::UndoPreset, || Ok(()))
                .unwrap_err()
                .contains("no live preset")
        );
        fs::remove_file(root.join("drop-no-undo")).unwrap();
        fs::write(root.join("drop-legacy-commands"), "").unwrap();
        assert!(
            child
                .live_action(LiveAction::RandomizeColor(7), || Ok(()))
                .unwrap_err()
                .contains("does not support")
        );
        assert!(child.can_update(&a, &a));
        fs::remove_file(root.join("drop-legacy-commands")).unwrap();
        for action in [
            LiveAction::RandomizeColor(u64::MAX),
            LiveAction::UndoColor,
            LiveAction::Remash(11),
            LiveAction::UndoPreset,
        ] {
            assert!(
                child
                    .live_action(action, || Ok(()))
                    .unwrap()
                    .contains("Scenes are unchanged")
            );
        }
        assert!(!child.can_update(&a, &a));
        let transcript = fs::read_to_string(root.join("drop-control")).unwrap();
        for command in [
            "FX 1 speed=1.25 hardcut=punchy\n",
            "FX 2 speed=1 hardcut=off\n",
            "COLOR_UNDO 3\n",
            "UNDO 4\n",
            "COLOR_ROLL 6 18446744073709551615\n",
            "COLOR_UNDO 7\n",
            "MASHUP 8 11\n",
            "UNDO 9\n",
        ] {
            assert!(transcript.contains(command), "{transcript}");
        }
    }

    #[test]
    fn milk2_export_publishes_staged_bytes_and_refuses_overwrite_or_single_deck() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("paperdrop");
        let python = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        fs::write(&bin, format!("{python}\n{}", r#"
import os, pathlib, sys
assert sys.argv[1] == '--export-milk2'
assert 'WAYLAND_DISPLAY' not in os.environ and os.environ['PIPEWIRE_RUNTIME_DIR'] == '/dev/null'
assert sys.argv[3:] in (['--milk2', '/imported pair.milk2'], ['--deck-b-bundled', '01-everforest-pulse.milk', '--blend-mode', 'mix', '--blend-weight', '0.5'])
pathlib.Path(sys.argv[2]).write_text('[Preset 1]\nfixture\n[Preset 2]\nfixture\n')
"#)).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let profile = dir.path().join("profile");
        let run = |settings| {
            Milk2Export {
                bin: bin.clone(),
                profile: profile.clone(),
                settings,
                deadline: Instant::now() + Duration::from_secs(3),
            }
            .run(&AtomicBool::new(false))
        };
        assert!(
            run(DropSettings::default())
                .unwrap_err()
                .contains("both decks")
        );
        for settings in [
            DropSettings {
                deck_b_bundled: Some("01-everforest-pulse.milk".into()),
                ..Default::default()
            },
            DropSettings {
                preset: DropPreset::Milk2 {
                    path: "/imported pair.milk2".into(),
                    override_blend: false,
                    override_weight: false,
                },
                ..Default::default()
            },
        ] {
            let status = run(settings.clone()).unwrap();
            let path = profile
                .join("double-presets")
                .join(status.strip_prefix("Exported ").unwrap());
            let raw = fs::read_to_string(path).unwrap();
            assert!(raw.contains("[Preset 2]"));
            assert!(run(settings).unwrap_err().contains("already exists"));
        }
        assert_eq!(
            fs::read_dir(profile.join("double-presets"))
                .unwrap()
                .count(),
            2
        );
        assert!(!profile.join("launcher.toml").exists());
    }

    #[test]
    fn dna_uses_the_same_four_absolute_paths_in_wallpaper_preview_and_both_exports() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin/paperdrop");
        fs::create_dir(bin.parent().unwrap()).unwrap();
        let catalog = root.path().join("share/paperdrop/presets");
        fs::create_dir_all(&catalog).unwrap();
        let names = [
            "1 motion.milk",
            "2 overlay.milk",
            "3 warp.milk",
            "4 comp.milk",
        ];
        for name in names {
            fs::write(catalog.join(name), "test milk").unwrap();
        }
        let python = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        let log = root.path().join("calls");
        fs::write(&bin, format!("{python}\nimport json, pathlib, sys\nwith open({log:?}, 'a') as f: print(json.dumps(sys.argv[1:]), file=f)\npathlib.Path(sys.argv[2]).write_text('test export')\n")).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let [motion, overlays, warp, comp] = names.map(str::to_owned);
        let preset = DropPreset::MashupSlots {
            motion,
            overlays,
            warp,
            comp,
        };
        let mut profile = fixture();
        let settings = DropSettings {
            preset: preset.clone(),
            deck_b_bundled: Some("b.milk".into()),
            ..Default::default()
        };
        profile.engine = Engine::Drop {
            settings: settings.clone(),
        };
        let expected: Vec<_> = names.iter().map(|name| catalog.join(name)).collect();
        let check =
            |argv: &[String]| {
                let mashup = argv.iter().position(|arg| arg == "--mashup").unwrap();
                let paths: Vec<_> = argv[mashup + 1]
                    .split(',')
                    .map(|part| Path::new(part).canonicalize().unwrap())
                    .collect();
                assert_eq!(paths, expected);
                assert!(!argv.iter().any(|arg| arg == "--mashup-dir"
                    || arg == "--mashup-seed"
                    || arg == "--audio"));
            };
        check(&style_at(&bin, &profile.engine).unwrap());
        check(&launch_args(&profile, false, Some(&bin)).unwrap());
        let out = root.path().join("profile");
        let stop = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        MashupExport {
            bin: bin.clone(),
            profile: out.clone(),
            preset,
            deadline,
        }
        .run(&stop)
        .unwrap();
        Milk2Export {
            bin: bin.clone(),
            profile: out,
            settings,
            deadline,
        }
        .run(&stop)
        .unwrap();
        let data = fs::read_to_string(log).unwrap();
        let calls: Vec<Vec<String>> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][0], "--export-mashup");
        assert_eq!(calls[1][0], "--export-milk2");
        assert!(!calls[0].iter().any(|arg| arg == "--deck-b-bundled"));
        assert!(
            calls[1]
                .windows(2)
                .any(|pair| pair == ["--deck-b-bundled", "b.milk"])
        );
        for call in calls {
            check(&call);
        }
        fs::remove_file(&expected[3]).unwrap();
        symlink(&expected[0], &expected[3]).unwrap();
        assert!(
            style_at(&bin, &profile.engine)
                .unwrap_err()
                .to_string()
                .contains(names[3])
        );
    }

    #[test]
    fn starter_and_mashup_args_use_only_the_selected_sources() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_str().unwrap();
        let mut p = fixture();
        for (preset, expected, external) in [
            (
                DropPreset::BundledPreset {
                    name: "10-aurora-warp.milk".into(),
                },
                vec!["--bundled-preset", "10-aurora-warp.milk"],
                false,
            ),
            (
                DropPreset::Mashup {
                    seed: u64::MAX,
                    dir: None,
                },
                vec!["--mashup-seed", "18446744073709551615"],
                false,
            ),
            (
                DropPreset::Mashup {
                    seed: 0,
                    dir: Some(folder.into()),
                },
                vec!["--mashup-dir", folder, "--mashup-seed", "0"],
                true,
            ),
        ] {
            let Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.preset = preset;
            settings.deck_b = None;
            settings.deck_b_bundled = Some("07-kaleido-lotus.milk".into());
            let mut reads = 0;
            assert_eq!(has_external_presets(settings), external);
            let stop = AtomicBool::new(false);
            preflight(settings, &stop, |path| {
                reads += 1;
                assert_eq!(path, dir.path());
                fs::metadata(path)
            })
            .unwrap();
            assert_eq!(reads, usize::from(external));
            if external {
                let file = dir.path().join("not-a-directory.milk");
                fs::write(&file, "").unwrap();
                assert!(preflight(settings, &stop, |_| fs::metadata(&file)).is_err());
                assert!(
                    preflight(settings, &stop, |_| fs::metadata(
                        file.with_extension("missing")
                    ))
                    .is_err()
                );
                assert_eq!(
                    preflight(settings, &AtomicBool::new(true), |_| panic!("cancelled"))
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::Interrupted
                );
            }
            let expected: Vec<_> = expected
                .into_iter()
                .chain(["--deck-b-bundled", "07-kaleido-lotus.milk"])
                .collect();
            let actual = args(&p, false).unwrap();
            assert_eq!(&actual[..expected.len()], &expected);
            assert_eq!(actual[expected.len()], "--blend-mode");
            assert!(!actual.iter().any(|arg| arg == "--audio"));

            let Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.deck_b_bundled = None;
            settings.deck_b = Some("/local/deck b.milk".into());
            let actual = args(&p, false).unwrap();
            let deck_b_at = expected.len() - 2;
            assert_eq!(&actual[..deck_b_at], &expected[..deck_b_at]);
            assert_eq!(
                &actual[deck_b_at..expected.len()],
                ["--deck-b", "/local/deck b.milk"]
            );
        }
    }

    fn listing_fixture(root: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = root.join("paperdrop");
        let python = include_str!("controller/mock_renderer.py")
            .lines()
            .next()
            .unwrap();
        fs::write(&bin, format!("{python}\nimport os, pathlib, signal, sys\nassert sys.stdin.read() == ''\nassert 'WAYLAND_DISPLAY' not in os.environ and os.environ['PIPEWIRE_RUNTIME_DIR'] == '/dev/null'\nroot = pathlib.Path(__file__).parent\nif sys.argv[1:] == ['--list-bundled-presets-json']:\n    if (root/'catalog.json').exists(): print((root/'catalog.json').read_text()); sys.exit(0)\n    sys.exit(2)\nassert sys.argv[1:] == ['--list-bundled-presets']\n(root/'pid').write_text(str(os.getpid()))\n{body}\n")).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        bin
    }

    fn assert_listing_reaped(root: &Path) {
        let pid = fs::read_to_string(root.join("pid")).unwrap();
        assert!(
            !Path::new("/proc").join(pid).exists(),
            "catalog child survived return"
        );
    }

    #[test]
    fn bundled_listing_validates_sorts_and_deduplicates() {
        let root = tempfile::tempdir().unwrap();
        let bin = listing_fixture(
            root.path(),
            r#"
os.write(2, b'ignored.milk\n')
os.write(1, b'z.milk\n../escape.milk\na.milk\nz.milk\nC:\\bad.milk\nwrong.MILK\nbad\x85.milk\nutf8\xc2\x85.milk\nbad\t.milk\nbad.milk\r\n' + b'x'*4096 + b'.milk\nlast.milk')
"#,
        );
        assert_eq!(
            list_bundled_presets(&bin, &AtomicBool::new(false))
                .into_iter()
                .map(|entry| {
                    assert_eq!(entry.mood, None);
                    entry.name
                })
                .collect::<Vec<_>>(),
            ["a.milk", "last.milk", "z.milk"]
        );
        assert_listing_reaped(root.path());
    }

    #[test]
    fn mood_catalog_sorts_by_index_and_falls_back_on_bad_json() {
        let root = tempfile::tempdir().unwrap();
        let bin = listing_fixture(root.path(), "print('legacy.milk')");
        let json = root.path().join("catalog.json");
        fs::write(
            &json,
            r#"[
            {"index": 7, "name": "b.milk", "mood": "minimal"},
            {"index": 0, "name": "../unsafe.milk", "mood": "ambient"},
            {"index": 5, "name": "z.milk", "mood": "organic"},
            {"index": 6, "name": "z.milk", "mood": "cyber"}
        ]"#,
        )
        .unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(
            list_bundled_presets(&bin, &stop),
            [
                Starter {
                    index: 5,
                    name: "z.milk".into(),
                    mood: Some(Mood::Organic)
                },
                Starter {
                    index: 7,
                    name: "b.milk".into(),
                    mood: Some(Mood::Minimal)
                },
            ]
        );
        assert!(
            !root.path().join("pid").exists(),
            "rich catalog ran legacy probe"
        );
        fs::write(json, "invalid JSON").unwrap();
        assert_eq!(
            list_bundled_presets(&bin, &stop),
            [Starter {
                index: 0,
                name: "legacy.milk".into(),
                mood: None
            },]
        );
        assert_listing_reaped(root.path());
    }

    #[test]
    fn cycle_flags_are_wallpaper_only_and_follow_the_published_contract() {
        let root = tempfile::tempdir().unwrap();
        let bin = mock_binary(root.path());
        let base = fixture();
        for (cycle, flags) in [
            (DropCycle::Seconds(5), vec!["--cycle-seconds", "5"]),
            (DropCycle::Bars(64), vec!["--beat-clock", "41925"]),
        ] {
            let mut p = base.clone();
            let Engine::Drop { settings } = &mut p.engine else {
                unreachable!()
            };
            settings.cycle = cycle;
            if matches!(cycle, DropCycle::Bars(_)) {
                settings.beat_clock = papertoy_profile_store::BeatClockSettings {
                    enabled: true,
                    port: 41925,
                };
                settings.preset = DropPreset::Directory {
                    path: "/milk presets".into(),
                };
            }
            let launch = args(&p, false).unwrap();
            assert!(launch.windows(2).any(|pair| pair == flags));
            assert_eq!(
                launch.windows(2).any(|pair| pair == ["--cycle-bars", "64"]),
                matches!(cycle, DropCycle::Bars(_))
            );
            assert!(!launch.iter().any(|arg| arg == "--preset-duration"
                || arg.starts_with("--audio")
                || arg == "--mood"));
            let offline = style(&p.engine).unwrap();
            assert!(
                offline
                    .windows(2)
                    .any(|pair| pair == ["--preset-duration", "30"])
            );
            assert!(
                !offline
                    .iter()
                    .any(|arg| arg.starts_with("--cycle") || arg == "--beat-clock")
            );
            let live = DropRenderer::start(&bin, &p, &AtomicBool::new(false), || Ok(()), false)
                .unwrap()
                .unwrap();
            assert!(!live.can_update(&p, &base));
            assert!(live.can_update(&p, &p));
        }
    }

    #[test]
    fn bundled_listing_degrades_on_old_empty_missing_or_oversized_catalogs() {
        let root = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        assert!(list_bundled_presets(&root.path().join("missing"), &stop).is_empty());
        for body in [
            "print('valid.milk', flush=True); sys.exit(1)",
            "pass",
            "print('valid.milk', flush=True); os.write(1, b'x'*65536); signal.pause()",
        ] {
            let bin = listing_fixture(root.path(), body);
            assert!(list_bundled_presets(&bin, &stop).is_empty(), "{body}");
            assert_listing_reaped(root.path());
        }
    }

    #[test]
    fn bundled_listing_times_out_and_reaps_a_stalled_child_even_after_eof() {
        let root = tempfile::tempdir().unwrap();
        let bin = listing_fixture(
            root.path(),
            "signal.signal(signal.SIGTERM, signal.SIG_IGN)\nprint('partial.milk', flush=True)\nos.close(1)\nsignal.pause()",
        );
        let start = Instant::now();
        assert!(list_bundled_presets(&bin, &AtomicBool::new(false)).is_empty());
        assert!((Duration::from_secs(2)..Duration::from_secs(3)).contains(&start.elapsed()));
        assert_listing_reaped(root.path());
    }

    #[test]
    fn quit_interrupts_and_reaps_bundled_listing_after_eof() {
        let root = tempfile::tempdir().unwrap();
        let bin = listing_fixture(
            root.path(),
            r#"
signal.signal(signal.SIGTERM, signal.SIG_IGN)
print('partial.milk', flush=True)
os.close(1)
pathlib.Path(__file__).with_name('catalog-closed').touch()
signal.pause()
"#,
        );
        let (alive, quit_workers) = std::sync::mpsc::channel();
        let mut ui = crate::settings::Settings {
            drop_renderer: Some(bin.clone()),
            quit_workers: Some(quit_workers),
            ..Default::default()
        };
        let stop = ui.stop.clone();
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let _alive = alive;
                list_bundled_presets(&bin, &stop)
            });
            let deadline = Instant::now() + Duration::from_secs(1);
            while !root.path().join("catalog-closed").exists() {
                assert!(Instant::now() < deadline, "catalog never closed stdout");
                std::thread::sleep(Duration::from_millis(5));
            }
            let before_quit = Instant::now();
            crate::quit(&mut ui);
            assert!(before_quit.elapsed() < Duration::from_millis(500));
            assert_listing_reaped(root.path());
            assert!(worker.join().unwrap().is_empty());
        });
    }

    #[test]
    fn drop_uses_literal_arguments_and_gates_microphone_at_launch() {
        let dir = tempfile::tempdir().unwrap();
        let preset = dir.path().join("deck A.milk");
        let second = dir.path().join("deck B.MILK");
        fs::write(&preset, "").unwrap();
        fs::write(&second, "").unwrap();
        let mut p = fixture();
        assert!(
            !args(&p, false)
                .unwrap()
                .iter()
                .any(|v| v.starts_with("--audio") || v.starts_with("--preset-dir"))
        );
        let Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.preset = DropPreset::File {
            path: preset.to_str().unwrap().into(),
        };
        settings.deck_b = Some(second.to_str().unwrap().into());
        settings.blend_mode = DropBlend::LumaKey;
        settings.audio = AudioMode::Microphone;
        p.selected_output = DisplayTarget::Named("DP-1".into());
        p.render.fps_cap = Some(17);
        assert!(args(&p, false).is_err());
        let live = args(&p, true).unwrap();
        assert_eq!(
            &live[..6],
            [
                "--preset",
                preset.to_str().unwrap(),
                "--deck-b",
                second.to_str().unwrap(),
                "--blend-mode",
                "luma-key"
            ]
        );
        assert!(live.ends_with(&[
            "--output".into(),
            "DP-1".into(),
            "--fps".into(),
            "17".into(),
            "--audio".into(),
            "--audio-source".into(),
            "mic".into()
        ]));
        fs::remove_file(&second).unwrap();
        assert!(
            args(&p, true).is_ok(),
            "argument construction must not stat presets"
        );
        let settings = super::settings(&p.engine).unwrap();
        let err = preflight(settings, &AtomicBool::new(false), |p| fs::metadata(p)).unwrap_err();
        assert!(err.to_string().contains(second.to_str().unwrap()));
    }

    #[test]
    fn legacy_live_control_retries_only_after_waiting_for_the_exit_status() {
        for (slow, cancelled) in [(false, false), (true, false), (false, true)] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let rejected = root.join("older-drop-rejected");
            fs::write(root.join("older-drop"), "").unwrap();
            fs::write(root.join("older-drop-eof-delay"), "").unwrap();
            if slow {
                fs::write(root.join("older-drop-slow-wrapper"), "").unwrap();
            }
            if cancelled {
                fs::write(root.join("older-drop-eof-stall"), "").unwrap();
            }
            let result = DropRenderer::start(
                &mock_binary(root),
                &fixture(),
                &AtomicBool::new(false),
                || {
                    if cancelled && rejected.exists() {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    Ok(())
                },
                false,
            );
            let old_pid = fs::read_to_string(&rejected).unwrap();
            assert!(
                !Path::new("/proc").join(old_pid).exists(),
                "unreaped rejecting wrapper"
            );
            if cancelled {
                assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::Interrupted));
                assert!(
                    !root.join("drop-pid").exists(),
                    "restarted after cancellation"
                );
            } else {
                let renderer = result.unwrap().expect("legacy READY");
                assert!(!renderer.native.has_control());
                assert!(
                    !fs::read_to_string(root.join("drop-args"))
                        .unwrap()
                        .contains("--live-control")
                );
                assert!(
                    Path::new("/proc")
                        .join(renderer.native.pid().to_string())
                        .exists()
                );
            }
        }
    }

    #[test]
    fn drop_status_protocol_is_bounded_and_reaps_failures() {
        use crate::native::Status;
        let stop = AtomicBool::new(false);
        for (mode, reason) in [
            ("drop-error", "BadPreset"),
            ("drop-invalid", "Invalid"),
            ("drop-eof", "closed its status pipe"),
            ("drop-stall", "timed out"),
            ("drop-wait", ""),
            ("", ""),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            if !mode.is_empty() {
                fs::write(root.join(mode), "").unwrap();
            }
            let mut r = NativeRenderer::start(
                "MilkDrop",
                &mock_binary(root),
                vec![],
                DisplayTarget::All,
                &stop,
                || Ok(()),
                Duration::from_secs(1),
            );
            let pid = fs::read_to_string(root.join("drop-pid")).unwrap();
            if mode.is_empty() {
                let r = r.as_mut().unwrap().as_mut().unwrap();
                fs::write(root.join("drop-lose-output"), "").unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                loop {
                    if let Some(status) = r.event().unwrap() {
                        assert_eq!(status, Status::WaitingForOutput);
                        break;
                    }
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(10));
                }
            } else if mode == "drop-wait" {
                assert!(matches!(r, Ok(None)));
            } else {
                assert!(matches!(&r, Err(e) if e.to_string().contains(reason)));
            }
            drop(r);
            assert!(
                !Path::new("/proc").join(pid).exists(),
                "leaked child for {mode}"
            );
        }
    }
}
