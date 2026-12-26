// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in local inputs. Only the Settings control router can turn input into a job.
use crate::{control::Command, preference_store::Preferences};
use papertoy_profile_store::{MAX_IDENTIFIER_BYTES, WallpaperProfile};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    net::{Ipv4Addr, UdpSocket},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const OSC_PORT: u16 = 41921;
const COOLDOWN: u16 = 5;
const PACKET: usize = 4096;
const STEP: Duration = Duration::from_millis(40);
const FRESH: Duration = Duration::from_millis(400);
const AUTO_TICK: Duration = Duration::from_millis(200);
pub const PORT_CONFLICT: &str = "OSC and the active beat clock cannot use the same port.";

fn default_port(port: &u16) -> bool {
    *port == OSC_PORT
}
fn default_cooldown(seconds: &u16) -> bool {
    *seconds == COOLDOWN
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub osc_enabled: bool,
    #[serde(skip_serializing_if = "default_port")]
    pub osc_port: u16,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub midi_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_scene_active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_scene_idle: Option<String>,
    #[serde(skip_serializing_if = "default_cooldown")]
    pub auto_scene_cooldown_secs: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            osc_enabled: false,
            osc_port: OSC_PORT,
            midi_enabled: false,
            midi_device: None,
            auto_scene_active: None,
            auto_scene_idle: None,
            auto_scene_cooldown_secs: COOLDOWN,
        }
    }
}

impl Config {
    pub fn auto_enabled(&self) -> bool {
        self.auto_scene_active.is_some() || self.auto_scene_idle.is_some()
    }
    fn enabled(&self) -> bool {
        self.osc_enabled || self.midi_enabled || self.auto_enabled()
    }
}

impl Preferences for Config {
    const FILENAME: &'static str = "performance.toml";
    fn validate(&self) -> io::Result<()> {
        if self.osc_port < 1024 {
            return Err(io::Error::other("OSC port must be from 1024 to 65535."));
        }
        if !(2..=300).contains(&self.auto_scene_cooldown_secs) {
            return Err(io::Error::other(
                "Auto-Scene cooldown must be from 2 to 300 seconds.",
            ));
        }
        if self
            .midi_device
            .as_deref()
            .is_some_and(|path| midi_basename(path).is_none())
        {
            return Err(io::Error::other(
                "Choose a discovered Linux RawMIDI device.",
            ));
        }
        for name in [&self.auto_scene_active, &self.auto_scene_idle]
            .into_iter()
            .flatten()
        {
            if !valid_scene(name) {
                return Err(io::Error::other("Expected an exact Saved Scene name."));
            }
        }
        Ok(())
    }
}

pub fn port_conflicts(port: u16, profile: &WallpaperProfile) -> bool {
    port != 0
        && match profile {
            WallpaperProfile::Independent { assignments, .. } => assignments
                .values()
                .any(|a| a.engine.beat_clock_port() == Some(port)),
            _ => profile
                .single()
                .is_some_and(|p| p.engine.beat_clock_port() == Some(port)),
        }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Knob {
    Weight,
    Bloom,
    DropSpeed,
    Kaleido,
    Xpulse,
    Xglow,
    Xvignette,
    PipesPulse,
    PipesSpeed,
}

impl Knob {
    fn bounds(self) -> (f32, f32) {
        match self {
            Self::DropSpeed => (0.25, 3.),
            Self::Kaleido => (1., 6.),
            Self::PipesPulse => (0., 2.),
            Self::PipesSpeed => (0.25, 4.),
            _ => (0., 1.),
        }
    }
    pub fn accepts(self, engine: &papertoy_profile_store::Engine) -> bool {
        use papertoy_profile_store::Engine;
        match self {
            Self::Weight | Self::Bloom | Self::DropSpeed | Self::Kaleido => {
                matches!(engine, Engine::Drop { .. })
            }
            Self::Xpulse | Self::Xglow | Self::Xvignette => matches!(engine, Engine::PaperX { .. }),
            Self::PipesPulse | Self::PipesSpeed => matches!(engine, Engine::Pipes { .. }),
        }
    }
}

pub type Knobs = BTreeMap<Knob, f32>;

#[derive(Debug)]
enum Input {
    Knob(Knob, f32),
    Pad(Command),
}

fn valid_scene(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_IDENTIFIER_BYTES && !name.chars().any(char::is_control)
}

fn osc_string<'a>(cursor: &mut &'a [u8]) -> Option<&'a str> {
    let end = cursor.iter().position(|&byte| byte == 0)?;
    let size = (end + 4) & !3;
    let (text, rest) = cursor.split_at_checked(size)?;
    if text[end..].iter().any(|&byte| byte != 0) {
        return None;
    }
    *cursor = rest;
    std::str::from_utf8(&text[..end]).ok()
}

fn sectors(value: f32) -> f32 {
    [1., 2., 4., 6.]
        .into_iter()
        .min_by(|a, b| (value - a).abs().total_cmp(&(value - b).abs()))
        .unwrap()
}

fn osc_message(mut bytes: &[u8]) -> Option<Input> {
    let address = osc_string(&mut bytes)?.strip_prefix("/runepaper/")?;
    let tag = osc_string(&mut bytes)?;
    use Knob::*;
    let knob = match address {
        "drop/weight" => Some(Weight),
        "drop/bloom" => Some(Bloom),
        "drop/speed" => Some(DropSpeed),
        "drop/kaleido" => Some(Kaleido),
        "paperx/pulse" => Some(Xpulse),
        "paperx/glow" => Some(Xglow),
        "paperx/vignette" => Some(Xvignette),
        "pipes/pulse" => Some(PipesPulse),
        "pipes/speed" => Some(PipesSpeed),
        _ => None,
    };
    if let Some(k) = knob {
        let value = match tag {
            ",f" => f32::from_be_bytes(bytes.try_into().ok()?),
            ",i" if k == Kaleido => i32::from_be_bytes(bytes.try_into().ok()?) as f32,
            _ => return None,
        };
        let (lo, hi) = k.bounds();
        if !value.is_finite() || (k != Kaleido && !(lo..=hi).contains(&value)) {
            return None;
        }
        return Some(Input::Knob(
            k,
            if k == Kaleido {
                sectors(value.clamp(lo, hi))
            } else {
                value
            },
        ));
    }
    let cmd = match (address, tag, bytes.is_empty()) {
        ("drop/color_roll", ",", true) => Command::ColorRoll { seed: None },
        ("drop/color_roll", ",i", false) => Command::ColorRoll {
            seed: Some(i32::from_be_bytes(bytes.try_into().ok()?) as i64 as u64),
        },
        ("drop/color_roll", ",h", false) => Command::ColorRoll {
            seed: Some(i64::from_be_bytes(bytes.try_into().ok()?) as u64),
        },
        ("drop/color_undo", ",", true) => Command::ColorUndo,
        ("drop/remash", ",", true) => Command::Remash { seed: None },
        ("drop/undo", ",", true) => Command::Undo,
        ("next", ",", true) => Command::Next,
        ("prev", ",", true) => Command::Prev,
        ("pause", ",", true) => Command::Pause,
        ("resume", ",", true) => Command::Resume,
        ("toggle_pause", ",", true) => Command::TogglePause,
        ("scene", ",s", false) => {
            let name = osc_string(&mut bytes)?;
            if !bytes.is_empty() || !valid_scene(name) {
                return None;
            }
            Command::Scene { name: name.into() }
        }
        _ => return None,
    };
    Some(Input::Pad(cmd))
}

fn osc_packet(bytes: &[u8]) -> Option<Vec<Input>> {
    fn parse(bytes: &[u8], depth: usize, out: &mut Vec<Input>) -> Option<()> {
        if bytes.is_empty() || bytes.len() % 4 != 0 || out.len() >= 64 {
            return None;
        }
        if let Some(mut bundle) = bytes.strip_prefix(b"#bundle\0") {
            if depth == 4 {
                return None;
            }
            // Accept immediate bundles only. Do not execute scheduled actions early.
            bundle = bundle.strip_prefix(&1u64.to_be_bytes())?;
            while !bundle.is_empty() {
                let (size, rest) = bundle.split_at_checked(4)?;
                let (item, remainder) =
                    rest.split_at_checked(u32::from_be_bytes(size.try_into().ok()?) as usize)?;
                parse(item, depth + 1, out)?;
                bundle = remainder;
            }
        } else {
            out.push(osc_message(bytes)?);
        }
        Some(())
    }
    if bytes.len() > PACKET {
        return None;
    }
    let mut inputs = Vec::new();
    parse(bytes, 0, &mut inputs)?;
    Some(inputs)
}

#[derive(Default)]
struct Midi {
    status: u8,
    data: [u8; 2],
    len: usize,
    sysex: bool,
}

impl Midi {
    fn feed(&mut self, byte: u8) -> Option<Input> {
        if byte >= 0xf8 {
            return None;
        } // MIDI real-time interleaves anywhere.
        if byte & 0x80 != 0 {
            self.len = 0;
            self.status = if byte < 0xf0 { byte } else { 0 };
            self.sysex = byte == 0xf0;
            return None;
        }
        if self.sysex || self.status == 0 {
            return None;
        }
        let kind = self.status & 0xf0;
        self.data[self.len] = byte;
        self.len += 1;
        if self.len != if matches!(kind, 0xc0 | 0xd0) { 1 } else { 2 } {
            return None;
        }
        self.len = 0;
        let [id, velocity] = self.data;
        if kind == 0xb0 {
            use Knob::*;
            let knob = match id {
                20 => Weight,
                21 => Bloom,
                22 => DropSpeed,
                23 => Kaleido,
                24 => Xpulse,
                25 => Xglow,
                26 => Xvignette,
                27 => PipesPulse,
                28 => PipesSpeed,
                _ => return None,
            };
            let (lo, hi) = knob.bounds();
            let value = lo + (hi - lo) * (f32::from(velocity) / 127.);
            let value = if knob == Kaleido {
                [1., 2., 4., 6.][usize::from(velocity / 32)]
            } else {
                value
            };
            Some(Input::Knob(knob, value))
        } else if kind == 0x90 && velocity > 0 {
            Some(Input::Pad(match id {
                36 => Command::Next,
                37 => Command::Prev,
                38 => Command::TogglePause,
                39 => Command::ColorRoll { seed: None },
                40 => Command::ColorUndo,
                41 => Command::Remash { seed: None },
                42 => Command::Undo,
                43 => Command::Pause,
                44 => Command::Resume,
                _ => return None,
            }))
        } else {
            None
        }
    }
}

fn midi_basename(path: &str) -> Option<&str> {
    let base = path.strip_prefix("/dev/snd/")?;
    let (card, device) = base.strip_prefix("midiC")?.split_once('D')?;
    let decimal = |s: &str| !s.is_empty() && s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit());
    (decimal(card) && decimal(device)).then_some(base)
}

fn pinned(file: &File) -> PathBuf {
    format!("/proc/self/fd/{}", file.as_raw_fd()).into()
}

fn midi_dir() -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open("/dev/snd")
}

fn rawmidi_meta(meta: &fs::Metadata) -> bool {
    meta.file_type().is_char_device() && libc::major(meta.rdev()) == 116
}

fn midi_devices() -> io::Result<Vec<String>> {
    let dir = midi_dir()?;
    let mut found = Vec::new();
    for entry in fs::read_dir(pinned(&dir))?.take(512).flatten() {
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        let path = format!("/dev/snd/{name}");
        if midi_basename(&path).is_some()
            && entry
                .path()
                .symlink_metadata()
                .is_ok_and(|m| rawmidi_meta(&m))
        {
            found.push(path);
        }
    }
    found.sort_unstable();
    Ok(found)
}

fn open_midi(path: &str) -> io::Result<File> {
    let name = midi_basename(path).ok_or_else(|| io::Error::other("Invalid RawMIDI path"))?;
    let dir = midi_dir()?;
    // Pin the node and validate it before a real open can reach a device driver.
    let node = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(pinned(&dir).join(name))?;
    if !rawmidi_meta(&node.metadata()?) {
        return Err(io::Error::other(
            "Expected an ALSA character device, not a link",
        ));
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(pinned(&node))
}

#[derive(Default)]
struct Pending {
    knobs: BTreeMap<Knob, (f32, Instant)>,
    pads: VecDeque<(Command, Instant)>,
}

pub enum Event {
    Knobs(Knobs),
    Pad(Command),
    Auto,
}

impl Pending {
    fn insert(&mut self, item: Input, now: Instant) {
        match item {
            Input::Knob(k, value) => {
                self.knobs.insert(k, (value, now));
            }
            Input::Pad(cmd) if self.pads.len() < 8 => self.pads.push_back((cmd, now)),
            _ => (),
        }
    }
    fn take(&mut self, now: Instant) -> Option<Event> {
        while let Some((command, at)) = self.pads.pop_front() {
            if now.saturating_duration_since(at) <= FRESH {
                return Some(Event::Pad(command));
            }
        }
        let knobs: Knobs = std::mem::take(&mut self.knobs)
            .into_iter()
            .filter(|(_, (_, at))| now.saturating_duration_since(*at) <= FRESH)
            .map(|(k, (v, _))| (k, v))
            .collect();
        (!knobs.is_empty()).then_some(Event::Knobs(knobs))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Music {
    Playing,
    Stopped,
    Unknown,
}

#[derive(Default)]
pub struct AutoScene {
    observed_play: bool,
    stopped_since: Option<Instant>,
    last: Option<Music>,
}

impl AutoScene {
    pub fn suspend(&mut self) {
        self.stopped_since = None;
    }
    pub fn next(&mut self, config: &Config, music: Music, now: Instant) -> Option<Music> {
        match music {
            Music::Playing => {
                self.observed_play = true;
                self.stopped_since = None;
            }
            Music::Stopped if self.observed_play => {
                let stopped = *self.stopped_since.get_or_insert(now);
                if now.saturating_duration_since(stopped).as_secs()
                    < u64::from(config.auto_scene_cooldown_secs)
                {
                    return None;
                }
            }
            _ => {
                self.stopped_since = None;
                return None;
            }
        }
        (self.last != Some(music)).then_some(music)
    }
    pub fn mark(&mut self, music: Music) {
        self.last = Some(music);
    }
}

pub type Done = crate::control::Reply;
pub struct Plan {
    pub config: Config,
    pub discover: bool,
    pub generation: u64,
}

pub fn run(
    plans: mpsc::Receiver<Plan>,
    stop: &AtomicBool,
    mut notify: impl FnMut(Option<Vec<String>>, String),
    mut dispatch: impl FnMut(u64, Event, Done),
) {
    let mut cfg = Config::default();
    let (mut osc, mut midi, mut done) = (
        None,
        None::<(File, Midi)>,
        None::<mpsc::Receiver<serde_json::Value>>,
    );
    let mut pending = Pending::default();
    let mut auto_due = Instant::now();
    let mut tick_due = Instant::now();
    let mut generation = 0;
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        match plans.recv_timeout(if cfg.enabled() {
            tick_due.saturating_duration_since(now)
        } else {
            AUTO_TICK
        }) {
            Ok(Plan {
                config,
                discover,
                generation: next_generation,
            }) => {
                generation = next_generation;
                pending = Pending::default();
                let mut messages = Vec::new();
                if (cfg.osc_enabled, cfg.osc_port) != (config.osc_enabled, config.osc_port)
                    || (config.osc_enabled && osc.is_none())
                {
                    osc = None;
                    if config.osc_enabled {
                        match UdpSocket::bind((Ipv4Addr::LOCALHOST, config.osc_port)).and_then(
                            |socket| {
                                socket.set_nonblocking(true)?;
                                Ok(socket)
                            },
                        ) {
                            Ok(socket) => {
                                osc = Some(socket);
                                messages.push(format!(
                                    "OSC listening on 127.0.0.1:{}.",
                                    config.osc_port
                                ));
                            }
                            Err(e) => messages.push(format!("Could not start OSC: {e}.")),
                        }
                    }
                }
                let mut devices = None;
                if config.midi_enabled && (!cfg.midi_enabled || discover) {
                    match midi_devices() {
                        Ok(found) => devices = Some(found),
                        Err(e) => {
                            devices = Some(Vec::new());
                            messages.push(format!("No RawMIDI devices available: {e}."));
                        }
                    }
                }
                if (cfg.midi_enabled, &cfg.midi_device)
                    != (config.midi_enabled, &config.midi_device)
                    || discover
                {
                    midi = None;
                    if config.midi_enabled
                        && let Some(path) = &config.midi_device
                    {
                        match open_midi(path) {
                            Ok(file) => {
                                midi = Some((file, Midi::default()));
                                messages.push(format!("RawMIDI reading {path}."));
                            }
                            Err(e) => messages.push(format!("Could not open RawMIDI: {e}.")),
                        }
                    }
                }
                if devices.is_some() || !messages.is_empty() {
                    notify(devices, messages.join(" "));
                }
                cfg = config;
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
        if !cfg.enabled() {
            continue;
        }
        let now = Instant::now();
        tick_due = now + STEP;
        if let Some(socket) = &osc {
            let mut packet = [0; PACKET + 1];
            for _ in 0..128 {
                let Ok((n, from)) = socket.recv_from(&mut packet) else {
                    break;
                };
                if from.ip().is_loopback()
                    && let Some(actions) = osc_packet(&packet[..n])
                {
                    for input in actions {
                        pending.insert(input, now);
                    }
                }
            }
        }
        if let Some((file, decoder)) = &mut midi {
            let mut buffer = [0; 1024];
            match file.read(&mut buffer) {
                Ok(n) if n != 0 => {
                    for byte in &buffer[..n] {
                        if let Some(input) = decoder.feed(*byte) {
                            pending.insert(input, now);
                        }
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    ()
                }
                _ => {
                    midi = None;
                    notify(
                        None,
                        "RawMIDI disconnected. Refresh devices to reconnect.".into(),
                    );
                }
            }
        }
        if let Some(reply) = &done {
            match reply.try_recv() {
                Err(mpsc::TryRecvError::Empty) => continue,
                Ok(result) => {
                    let message = result["error"]["message"]
                        .as_str()
                        .or_else(|| result["message"].as_str());
                    if let Some(text) = message {
                        notify(None, text.into());
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => (),
            }
        }
        done = None;
        let event = if cfg.auto_enabled() && now >= auto_due {
            auto_due = now + AUTO_TICK;
            Some(Event::Auto)
        } else {
            pending.take(now)
        };
        if let Some(event) = event {
            let (tx, rx) = mpsc::sync_channel(1);
            dispatch(generation, event, tx);
            done = Some(rx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(packet: &mut Vec<u8>, value: &str) {
        packet.extend_from_slice(value.as_bytes());
        packet.resize((packet.len() + 4) & !3, 0);
    }
    fn msg(address: &str, tag: &str, arg: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        string(&mut bytes, &format!("/runepaper/{address}"));
        string(&mut bytes, tag);
        bytes.extend(arg);
        bytes
    }

    #[test]
    fn osc_knobs_and_pads_are_strictly_typed() {
        for (path, knob) in [
            ("drop/weight", Knob::Weight),
            ("drop/bloom", Knob::Bloom),
            ("drop/speed", Knob::DropSpeed),
            ("paperx/pulse", Knob::Xpulse),
            ("paperx/glow", Knob::Xglow),
            ("paperx/vignette", Knob::Xvignette),
            ("pipes/pulse", Knob::PipesPulse),
            ("pipes/speed", Knob::PipesSpeed),
        ] {
            assert!(
                matches!(osc_packet(&msg(path, ",f", &0.5f32.to_be_bytes())).unwrap().as_slice(), [Input::Knob(k, 0.5)] if *k == knob)
            );
            for v in [-1., 10., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(
                    osc_packet(&msg(path, ",f", &v.to_be_bytes())).is_none(),
                    "{path}: {v}"
                );
            }
            assert!(osc_packet(&msg(path, ",i", &1i32.to_be_bytes())).is_none());
        }
        assert!(matches!(
            osc_packet(&msg("drop/kaleido", ",i", &3i32.to_be_bytes()))
                .unwrap()
                .as_slice(),
            [Input::Knob(Knob::Kaleido, 2.)]
        ));
        assert!(matches!(
            osc_packet(&msg("drop/kaleido", ",f", &5.5f32.to_be_bytes()))
                .unwrap()
                .as_slice(),
            [Input::Knob(Knob::Kaleido, 6.)]
        ));
        assert!(matches!(
            osc_packet(&msg("drop/color_roll", ",i", &(-1i32).to_be_bytes()))
                .unwrap()
                .as_slice(),
            [Input::Pad(Command::ColorRoll {
                seed: Some(u64::MAX)
            })]
        ));
        assert!(matches!(
            osc_packet(&msg("drop/color_roll", ",h", &900i64.to_be_bytes()))
                .unwrap()
                .as_slice(),
            [Input::Pad(Command::ColorRoll { seed: Some(900) })]
        ));
        let mut name = Vec::new();
        string(&mut name, "Exact Name ✨");
        assert!(
            matches!(osc_packet(&msg("scene", ",s", &name)).unwrap().as_slice(), [Input::Pad(Command::Scene { name })] if name == "Exact Name ✨")
        );
        for path in [
            "drop/color_roll",
            "drop/color_undo",
            "drop/remash",
            "drop/undo",
            "next",
            "prev",
            "pause",
            "resume",
            "toggle_pause",
        ] {
            assert!(matches!(
                osc_packet(&msg(path, ",", &[])).unwrap().as_slice(),
                [Input::Pad(_)]
            ));
        }
    }

    #[test]
    fn osc_rejects_malformed_padding_lengths_tags_and_nested_timings() {
        let valid = msg("pause", ",", &[]);
        let mut padding = valid.clone();
        padding[15] = b'x';
        let mut type_padding = valid.clone();
        *type_padding.last_mut().unwrap() = 1;
        for invalid in [
            padding,
            type_padding,
            msg("pause", "", &[]),
            msg("pause", ",T", &[]),
            msg("pause", ",", &[0; 4]),
            vec![0; 4100],
            msg("scene", ",s", b"\xff\0\0\0"),
            msg("scene", ",s", &[0; 4]),
            msg("scene", ",s", b"abcd"),
            msg("drop/color_roll", ",h", &[0; 4]),
            valid[..valid.len() - 1].to_vec(),
        ] {
            assert!(osc_packet(&invalid).is_none(), "{invalid:?}");
        }
        let mut bundle = b"#bundle\0".to_vec();
        bundle.extend(1u64.to_be_bytes());
        bundle.extend((valid.len() as u32).to_be_bytes());
        bundle.extend(valid);
        assert!(matches!(
            osc_packet(&bundle).unwrap().as_slice(),
            [Input::Pad(Command::Pause)]
        ));
        bundle.extend([0; 4]);
        assert!(osc_packet(&bundle).is_none());
        bundle.truncate(bundle.len() - 4);
        bundle[15] = 2;
        assert!(osc_packet(&bundle).is_none());
    }

    #[test]
    fn midi_running_status_survives_realtime_but_not_system_common() {
        let input: Vec<_> = [
            0xb1, 20, 0xf8, 127, 23, 64, 24, 0, 0xf1, 20, 127, 0xc1, 4, 8, 0x92, 36, 5, 37, 0, 40,
            1, 0x82, 42, 100, 0xf0, 20, 127, 0xf7, 43, 10, 0x92, 44, 5,
        ]
        .into_iter()
        .scan(Midi::default(), |midi, byte| Some(midi.feed(byte)))
        .flatten()
        .collect();
        assert!(matches!(
            input.as_slice(),
            [
                Input::Knob(Knob::Weight, 1.),
                Input::Knob(Knob::Kaleido, 4.),
                Input::Knob(Knob::Xpulse, 0.),
                Input::Pad(Command::Next),
                Input::Pad(Command::ColorUndo),
                Input::Pad(Command::Resume)
            ]
        ));
    }

    #[test]
    fn midi_paths_are_exact_and_metadata_excludes_links_and_unrelated_devices() {
        assert_eq!(midi_basename("/dev/snd/midiC12D0"), Some("midiC12D0"));
        for path in [
            "midiC0D0",
            "/dev/snd/../snd/midiC0D0",
            "/dev/snd//midiC0D0",
            "/dev/snd/midiC0D0/",
            "/dev/snd/midiC0D",
            "/dev/snd/midiCD0",
            "/dev/snd/midiC１D0",
            "/dev/snd/midiC0D0\0",
            "/dev/null",
        ] {
            assert!(midi_basename(path).is_none(), "{path}");
            assert_eq!(
                open_midi(path).unwrap_err().to_string(),
                "Invalid RawMIDI path"
            );
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("midiC0D0");
        std::os::unix::fs::symlink("/dev/null", &path).unwrap();
        assert!(!rawmidi_meta(&path.symlink_metadata().unwrap()));
        assert!(!rawmidi_meta(&fs::metadata("/dev/null").unwrap()));
        assert!(!rawmidi_meta(&root.path().metadata().unwrap()));
    }

    #[test]
    fn preference_defaults_are_empty_and_clock_conflicts_require_active_port() {
        let cfg = Config::default();
        assert_eq!(toml::to_string(&cfg).unwrap(), "");
        assert_eq!(toml::from_str::<Config>("").unwrap(), cfg);
        let mut invalid = cfg.clone();
        invalid.osc_port = 1023;
        assert!(invalid.validate().is_err());
        invalid.osc_port = 65535;
        invalid.auto_scene_cooldown_secs = 301;
        assert!(invalid.validate().is_err());
        invalid.auto_scene_cooldown_secs = 2;
        assert!(invalid.validate().is_ok());
        let mut p = crate::drop::fixture();
        let papertoy_profile_store::Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.beat_clock.port = cfg.osc_port;
        assert!(!port_conflicts(
            cfg.osc_port,
            &WallpaperProfile::LegacyNamed(p.clone())
        ));
        let papertoy_profile_store::Engine::Drop { settings } = &mut p.engine else {
            unreachable!()
        };
        settings.beat_clock.enabled = true;
        assert!(port_conflicts(
            cfg.osc_port,
            &WallpaperProfile::LegacyNamed(p)
        ));
    }

    #[test]
    fn auto_scene_keeps_hysteresis_and_ignores_missing_telemetry() {
        let at = Instant::now();
        let cfg = Config::default();
        let mut rules = AutoScene::default();
        assert!(rules.next(&cfg, Music::Stopped, at).is_none());
        assert!(rules.next(&cfg, Music::Playing, at) == Some(Music::Playing));
        rules.mark(Music::Playing);
        assert!(rules.next(&cfg, Music::Stopped, at).is_none());
        assert!(
            rules
                .next(&cfg, Music::Unknown, at + Duration::from_secs(6))
                .is_none()
        );
        assert!(
            rules
                .next(&cfg, Music::Stopped, at + Duration::from_secs(7))
                .is_none()
        );
        assert!(
            rules
                .next(&cfg, Music::Playing, at + Duration::from_secs(8))
                .is_none()
        );
        assert!(
            rules
                .next(&cfg, Music::Stopped, at + Duration::from_secs(9))
                .is_none()
        );
        assert!(
            rules
                .next(&cfg, Music::Stopped, at + Duration::from_secs(13))
                .is_none()
        );
        assert!(
            rules.next(&cfg, Music::Stopped, at + Duration::from_secs(14)) == Some(Music::Stopped)
        );
        rules.mark(Music::Stopped);
        assert!(
            rules
                .next(&cfg, Music::Stopped, at + Duration::from_secs(20))
                .is_none()
        );
        assert!(
            rules.next(&cfg, Music::Playing, at + Duration::from_secs(21)) == Some(Music::Playing)
        );
    }

    #[test]
    fn flood_coalesces_latest_knobs_and_drops_stale_pads() {
        let mut q = Pending::default();
        let at = Instant::now();
        for n in 0..10_000 {
            q.insert(Input::Knob(Knob::Bloom, n as f32), at);
            q.insert(Input::Pad(Command::Pause), at);
        }
        let later = at + FRESH + Duration::from_millis(1);
        q.insert(Input::Knob(Knob::Weight, 0.25), later);
        q.insert(Input::Knob(Knob::Bloom, 0.5), later);
        assert_eq!(q.knobs.len(), 2);
        assert_eq!(q.pads.len(), 8);
        let Some(Event::Knobs(last)) = q.take(later) else {
            panic!("Missing coalesced knobs");
        };
        assert_eq!(last, [(Knob::Bloom, 0.5), (Knob::Weight, 0.25)].into());
        assert!(q.take(later).is_none());
    }
}
