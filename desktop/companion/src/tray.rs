//! Linux SNI: send portable symbolic-style pixels directly to the panel.
use crate::controller::{Action, Playback, Quiet};
use crate::screensaver::ScreensaverState;
use crate::settings::Settings;
use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const TRAY_SIZE: usize = 24;
const SPIN_FRAMES: usize = 32;
const SPIN_INTERVAL: Duration = Duration::from_millis(125);
const RESTING_PHASE: f64 = 12.0 / 90.0;
const SCENE_PREFIX: &str = "scene:";
const SCENE_LIMIT: usize = 8;

pub(super) fn scene_items(s: &Settings) -> impl Iterator<Item = TrayItem> + '_ {
    scene_entries(s).map(|(id, _, scene)| {
        TrayItem::action(id, format!("Scene: {}", scene.name)).enabled(s.tray_scene_enabled())
    })
}

fn scene_entries(s: &Settings) -> impl Iterator<Item = (String, &str, &crate::scenes::Scene)> {
    s.scenes.entries().take(SCENE_LIMIT).map(|(key, scene)| {
        let hash = blake3::hash(key.as_bytes()).to_hex();
        (format!("{SCENE_PREFIX}{hash}"), key.as_str(), scene)
    })
}

fn quick_switch(s: &mut Settings, id: &str, open_settings: impl FnOnce()) {
    let key = scene_entries(s)
        .find(|(item, _, _)| item == id)
        .map(|(_, key, _)| key.to_owned());
    if let Some(key) = key
        && s.apply_tray_scene(&key)
    {
        open_settings();
    }
}

struct AnimState {
    spinning: bool,
    reduced_motion: bool,
    closed: bool,
}

impl AnimState {
    fn should_spin(&self) -> bool {
        self.spinning && !self.reduced_motion
    }
}

pub struct TrayHandle {
    tray: Arc<Tray>,
    state: Arc<(Mutex<AnimState>, Condvar)>,
    animator: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub fn set_tooltip(&self, tooltip: impl Into<String>) {
        self.tray.set_tooltip(tooltip);
    }

    pub fn set_menu(&self, menu: Vec<TrayItem>) {
        self.tray.set_menu(menu);
    }

    pub fn set_spinning(&self, spinning: bool) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.spinning != spinning {
            guard.spinning = spinning;
            cvar.notify_all();
        }
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.reduced_motion != reduced {
            guard.reduced_motion = reduced;
            cvar.notify_all();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            guard.spinning = false;
            cvar.notify_all();
        }
        if let Some(worker) = self.animator.take() {
            let _ = worker.join();
        }
    }
}

pub fn raise(app: &AppHandle<Settings>, token: Option<String>) {
    if let Some(token) = token {
        app.activate(token);
    } else {
        app.open();
    }
}
pub fn tooltip(status: String, microphone: Option<papertoy_profile_store::AudioMode>) -> String {
    match microphone {
        Some(mode) => format!(
            "RunePaper — {} capture requested · {status}",
            crate::audio_preferences::label(mode)
        ),
        None => status,
    }
}
fn menu(
    playback: Playback,
    quiet: Quiet,
    screensaver_enabled: ScreensaverState,
    pending: bool,
) -> Vec<TrayItem> {
    audio_menu(playback, quiet, screensaver_enabled, pending, false, false)
}
pub fn audio_menu(
    playback: Playback,
    quiet: Quiet,
    screensaver_enabled: ScreensaverState,
    pending: bool,
    microphone: bool,
    can_interrupt: bool,
) -> Vec<TrayItem> {
    let mut items = vec![TrayItem::action("open", "Open settings")];
    match playback {
        Playback::Running => {
            let label = if microphone {
                "Stop microphone & pause wallpaper"
            } else {
                "Pause wallpaper"
            };
            items.push(TrayItem::action("pause", label).enabled(!pending || can_interrupt))
        }
        Playback::Paused => items.push(
            TrayItem::action("resume", "Resume wallpaper")
                .enabled(!pending && !quiet.blocks_playback()),
        ),
        Playback::Idle => (),
    }
    items.extend([
        TrayItem::action("screensaver", screensaver_enabled.toggle_label()).enabled(!pending),
        TrayItem::action("quiet", quiet.toggle_label()).enabled(!pending || can_interrupt),
        TrayItem::action("screensaver-now", "Start screensaver now")
            .enabled(!quiet.blocks_playback()),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit Papertoy Desktop"),
    ]);
    items
}
pub(super) fn pause(s: &mut Settings) {
    if s.playback == Playback::Running {
        s.send(Action::Pause);
    }
}
pub fn create(
    app: AppHandle<Settings>,
    quiet: Quiet,
    screensaver_enabled: ScreensaverState,
) -> Option<TrayHandle> {
    let pixmap = rune::image::png_rgba8(include_bytes!("art/papertoy-tray.png"))
        .inspect_err(|e| eprintln!("Papertoy tray icon unavailable: {e}"))
        .ok()?;
    let static_icon = TrayIcon::rgba(pixmap.width(), pixmap.height(), pixmap.into_raw());
    let spec = TraySpec::new("papertoy-desktop", "Papertoy Desktop", static_icon.clone())
        // Some hosts (including Quickshell) prefer any nonempty IconName, even
        // when the application-specific name is missing from their icon theme.
        // The transparent pixels also let panels such as Sitka recolor the dots.
        .tooltip(format!("Papertoy: {}", quiet.status()))
        .menu(menu(Playback::Idle, quiet, screensaver_enabled, true));
    let tray = Arc::new(
        Tray::new(spec, move |evt| match evt {
            TrayEvent::Activate { token } => raise(&app, token),
            TrayEvent::Menu(id) if id == "open" => raise(&app, None),
            TrayEvent::Menu(id) if id == "pause" => app.update(|s, _| pause(s)),
            TrayEvent::Menu(id) if id == "resume" => app.update(|s, _| {
                if s.playback == Playback::Paused {
                    s.send(Action::Resume)
                }
            }),
            TrayEvent::Menu(id) if id == "screensaver" => {
                app.update(|s, _| s.toggle_screensaver_enabled())
            }
            TrayEvent::Menu(id) if id == "screensaver-now" => {
                app.update(|s, _| s.start_screensaver_now())
            }
            TrayEvent::Menu(id) if id == "quiet" => app.update(|s, _| s.toggle_quiet()),
            TrayEvent::Menu(id) if id == "playlist-next" => {
                let window = app.clone();
                app.update(move |s, _| {
                    if s.playlist_next(false) {
                        raise(&window, None);
                    }
                });
            }
            TrayEvent::Menu(id) if id.starts_with(SCENE_PREFIX) => {
                let window = app.clone();
                app.update(move |s, _| quick_switch(s, &id, || raise(&window, None)));
            }
            TrayEvent::Menu(id) if id == "quit" => {
                let window = app.clone();
                app.update(move |s, tx| {
                    if s.editor.dirty() {
                        window.open();
                    }
                    crate::editor::request_quit(s, tx);
                });
            }
            _ => (),
        })
        .inspect_err(|e| eprintln!("Papertoy tray unavailable: {e}"))
        .ok()?,
    );

    let state = Arc::new((
        Mutex::new(AnimState {
            spinning: false,
            reduced_motion: false,
            closed: false,
        }),
        Condvar::new(),
    ));
    let anim_tray = Arc::clone(&tray);
    let anim_state = Arc::clone(&state);
    let animator = thread::Builder::new()
        .name("papertoy-tray-spin".into())
        .spawn(move || {
            run_tray_animator(anim_state, static_icon, |icon| {
                anim_tray.set_icon(icon).is_ok()
            })
        })
        .inspect_err(|e| eprintln!("Papertoy tray spinner unavailable: {e}"))
        .ok();

    Some(TrayHandle {
        tray,
        state,
        animator,
    })
}

fn run_tray_animator(
    state: Arc<(Mutex<AnimState>, Condvar)>,
    static_icon: TrayIcon,
    mut set_icon: impl FnMut(TrayIcon) -> bool,
) {
    let mut frames: Option<Vec<TrayIcon>> = None;
    let (lock, cvar) = &*state;
    let mut frame_idx = 0usize;
    let mut showing_static = true;

    loop {
        {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !guard.closed && !guard.should_spin() {
                if !showing_static {
                    drop(guard);
                    if !set_icon(static_icon.clone()) {
                        return;
                    }
                    showing_static = true;
                    frame_idx = 0;
                    guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            if guard.closed {
                return;
            }
        }
        let frames = frames.get_or_insert_with(|| build_spin_frames(&static_icon));
        frame_idx = (frame_idx + 1) % frames.len();
        if !set_icon(frames[frame_idx].clone()) {
            return;
        }
        showing_static = false;

        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return;
        }
        if guard.should_spin() {
            let _ = cvar
                .wait_timeout(guard, SPIN_INTERVAL)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn build_spin_frames(static_icon: &TrayIcon) -> Vec<TrayIcon> {
    let points = build_a24_points();
    (0..SPIN_FRAMES)
        .map(|i| {
            if i == 0 {
                static_icon.clone()
            } else {
                let phase = (RESTING_PHASE + (i as f64) / (SPIN_FRAMES as f64)).rem_euclid(1.0);
                let rgba = render_a24_frame(&points, phase);
                TrayIcon::rgba(TRAY_SIZE as u32, TRAY_SIZE as u32, rgba)
            }
        })
        .collect()
}

/// 20 vertices + 30 edge midpoints of a unit-circumradius regular dodecahedron.
fn build_a24_points() -> Vec<([f64; 3], bool)> {
    let phi = (1.0 + 5.0_f64.sqrt()) * 0.5;
    let inv_phi = 1.0 / phi;
    let r0 = 3.0_f64.sqrt();

    let mut verts = Vec::with_capacity(20);
    for sx in [-1.0, 1.0] {
        for sy in [-1.0, 1.0] {
            for sz in [-1.0, 1.0] {
                verts.push([sx / r0, sy / r0, sz / r0]);
            }
        }
    }
    for sy in [-inv_phi, inv_phi] {
        for sz in [-phi, phi] {
            verts.push([0.0, sy / r0, sz / r0]);
        }
    }
    for sx in [-inv_phi, inv_phi] {
        for sy in [-phi, phi] {
            verts.push([sx / r0, sy / r0, 0.0]);
        }
    }
    for sx in [-phi, phi] {
        for sz in [-inv_phi, inv_phi] {
            verts.push([sx / r0, 0.0, sz / r0]);
        }
    }

    let edge_len = 2.0 / (phi * r0);
    let mut pts = Vec::with_capacity(50);
    for &v in &verts {
        pts.push((v, true));
    }
    for i in 0..verts.len() {
        for j in (i + 1)..verts.len() {
            let dx = verts[i][0] - verts[j][0];
            let dy = verts[i][1] - verts[j][1];
            let dz = verts[i][2] - verts[j][2];
            if ((dx * dx + dy * dy + dz * dz).sqrt() - edge_len).abs() < 1e-4 {
                pts.push((
                    [
                        0.5 * (verts[i][0] + verts[j][0]),
                        0.5 * (verts[i][1] + verts[j][1]),
                        0.5 * (verts[i][2] + verts[j][2]),
                    ],
                    false,
                ));
            }
        }
    }
    pts
}

fn rot_axis(p: [f64; 3], axis: [f64; 3], rad: f64) -> [f64; 3] {
    let n = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    let (ax, ay, az) = (axis[0] / n, axis[1] / n, axis[2] / n);
    let (s, c) = rad.sin_cos();
    let [x, y, z] = p;
    let dot = ax * x + ay * y + az * z;
    let cx = ay * z - az * y;
    let cy = az * x - ax * z;
    let cz = ax * y - ay * x;
    [
        x * c + cx * s + ax * dot * (1.0 - c),
        y * c + cy * s + ay * dot * (1.0 - c),
        z * c + cz * s + az * dot * (1.0 - c),
    ]
}

fn rot_xyz(p: [f64; 3], rx: f64, ry: f64, rz: f64) -> [f64; 3] {
    let [mut x, mut y, mut z] = p;
    let (sx, cx) = rx.sin_cos();
    (y, z) = (y * cx - z * sx, y * sx + z * cx);
    let (sy, cy) = ry.sin_cos();
    (x, z) = (x * cy + z * sy, -x * sy + z * cy);
    let (sz, cz) = rz.sin_cos();
    (x, y) = (x * cz - y * sz, x * sz + y * cz);
    [x, y, z]
}

/// Rasterize one 24x24 white-on-transparent A-24 frame with 4x4 subpixel anti-aliasing.
fn render_a24_frame(points: &[([f64; 3], bool)], phase: f64) -> Vec<u8> {
    let size = TRAY_SIZE as f64;
    let half = size * 0.5;
    let cam_z = 3.15;
    let focal = size * 1.04;
    let dz_near = cam_z - 1.02;
    let dz_far = cam_z + 1.02;

    let theta = std::f64::consts::TAU * phase;
    let wobble_x = 0.22 * theta.sin();
    let wobble_z = 0.14 * theta.cos();

    let mut dots: Vec<(f64, f64, f64, f64, f64)> = Vec::with_capacity(points.len());
    for &(pt, is_vert) in points {
        let p = rot_axis(pt, [0.30, 0.92, 0.24], theta);
        let p = rot_xyz(p, 0.34 + wobble_x, 0.0, wobble_z);
        let dz = cam_z - p[2];
        let sx = half + focal * p[0] / dz;
        let sy = half - focal * p[1] / dz;
        let depth_t = ((dz - dz_near) / (dz_far - dz_near)).clamp(0.0, 1.0);
        let base = if is_vert { 0.044 } else { 0.025 } * size;
        let r = base * (cam_z / dz).powf(1.35);
        let op = if is_vert {
            1.0 + (0.24 - 1.0) * depth_t.powf(1.15)
        } else {
            0.75 + (0.14 - 0.75) * depth_t.powf(1.2)
        };
        dots.push((dz, sx, sy, r, op));
    }
    // Painter's sort: farthest first.
    dots.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut alpha = [0.0_f64; TRAY_SIZE * TRAY_SIZE];
    const SUB: usize = 4;
    let sub_step = 1.0 / (SUB as f64);
    let sub_weight = 1.0 / ((SUB * SUB) as f64);

    for &(_, cx, cy, r, op) in &dots {
        let r2 = r * r;
        let x0 = (cx - r).floor().max(0.0) as usize;
        let x1 = (cx + r).ceil().min(size) as usize;
        let y0 = (cy - r).floor().max(0.0) as usize;
        let y1 = (cy + r).ceil().min(size) as usize;
        for py in y0..y1 {
            for px in x0..x1 {
                let mut hits = 0usize;
                for sy in 0..SUB {
                    let y = py as f64 + (sy as f64 + 0.5) * sub_step;
                    let dy = y - cy;
                    for sx in 0..SUB {
                        let x = px as f64 + (sx as f64 + 0.5) * sub_step;
                        let dx = x - cx;
                        if dx * dx + dy * dy <= r2 {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    let src_a = op * (hits as f64) * sub_weight;
                    let dst = &mut alpha[py * TRAY_SIZE + px];
                    *dst = src_a + *dst * (1.0 - src_a);
                }
            }
        }
    }

    let mut rgba = vec![0u8; TRAY_SIZE * TRAY_SIZE * 4];
    for (i, &a) in alpha.iter().enumerate() {
        let a_u8 = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        if a_u8 > 0 {
            let off = i * 4;
            rgba[off] = 255;
            rgba[off + 1] = 255;
            rgba[off + 2] = 255;
            rgba[off + 3] = a_u8;
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::Controller;
    use papertoy_profile_store::{AudioMode, Engine};
    use std::{fs, os::unix::fs::PermissionsExt, sync::mpsc};

    #[test]
    fn scenes_appear_after_loading_and_are_disabled_in_both_quiet_states() {
        let mut state = Settings::default();
        state.scenes = crate::scenes::Scenes::loading();
        state.generation = 1;
        let (worker, jobs) = mpsc::sync_channel(1);
        state.worker = Some(worker);
        assert_eq!(scene_items(&state).count(), 0);
        let mut loaded = crate::scenes::Scenes::default();
        for i in 0..10 {
            loaded
                .insert(
                    &format!("Example {i}"),
                    crate::scenes::tests::shader().into(),
                    |_| Ok(()),
                )
                .unwrap();
        }
        state.scenes_loaded(loaded);
        let id = scene_entries(&state).next().unwrap().0;
        let item = TrayItem::action(&id, "Scene: Example 0");
        for quiet in [Quiet::Off, Quiet::On, Quiet::Unavailable] {
            state.quiet = quiet;
            assert_eq!(scene_items(&state).count(), SCENE_LIMIT);
            assert!(
                state
                    .tray_menu()
                    .contains(&item.clone().enabled(quiet == Quiet::Off))
            );
            if quiet.blocks_playback() {
                let generation = state.generation;
                quick_switch(&mut state, &id, || panic!("opened Settings in Quiet"));
                assert_eq!(state.generation, generation);
                assert!(jobs.try_recv().is_err());
            }
        }
        state.scenes.remove("example 0", |_| Ok(())).unwrap();
        assert!(!state.tray_menu().contains(&item.enabled(false)));
    }

    #[test]
    fn quick_switch_applies_normal_scenes_and_opens_settings_for_one_shot_mic_consent() {
        for mode in [AudioMode::Off, AudioMode::Microphone] {
            let dir = tempfile::tempdir().unwrap();
            let renderer = dir.path().join("renderer");
            fs::write(&renderer, include_str!("controller/mock_renderer.py")).unwrap();
            fs::set_permissions(&renderer, fs::Permissions::from_mode(0o700)).unwrap();
            let profile = dir.path().join("profile");
            let mut state = Settings::default();
            state.quiet = Quiet::Off;
            // Tray switching is available even if the last visible page was not Wallpaper.
            state.page = crate::settings::Page::Experimental;
            let (jobs, requests) = mpsc::sync_channel(2);
            let (reports, replies) = mpsc::channel();
            state.worker = Some(jobs);
            let controller = Controller::new(
                renderer,
                dir.path().into(),
                profile.clone(),
                state.stop.clone(),
            );
            let thread = thread::spawn(move || {
                controller.run(requests, |r| {
                    let _ = reports.send(r);
                })
            });
            let report = |s: &mut Settings| {
                let generation = s.generation;
                loop {
                    let received = replies.recv_timeout(Duration::from_secs(4)).unwrap();
                    if received.id == generation {
                        s.report(received);
                        break;
                    }
                }
            };
            state.send(Action::LoadDraft);
            report(&mut state);
            let mut snapshot = crate::scenes::tests::shader();
            let Engine::PaperToy { audio, .. } = &mut snapshot.engine else {
                unreachable!()
            };
            audio.mode = mode;
            state
                .scenes
                .insert("Night shift", snapshot.clone().into(), |_| Ok(()))
                .unwrap();
            let id = scene_entries(&state).next().unwrap().0;
            let mut opened = false;
            quick_switch(&mut state, &id, || opened = true);
            assert_eq!(opened, mode.uses_microphone());
            report(&mut state);
            let launcher = profile.join("launcher.toml");
            if mode.uses_microphone() {
                assert!(!launcher.exists());
                assert!(
                    !dir.path().join("argv").exists(),
                    "renderer started without consent"
                );
                assert_ne!(state.playback, Playback::Running);
                let token = state.microphone_prompt.as_ref().unwrap().0;
                assert_eq!(token, state.generation);
                assert!(state.live_microphone().is_none());
                state.send(Action::CancelMicrophone);
                report(&mut state);
                assert!(state.microphone_prompt.is_none());
                state.send(Action::ConfirmMicrophone(token));
                assert_eq!(state.generation, token + 1);
                assert!(!launcher.exists());
            } else {
                assert_eq!(state.playback, Playback::Running);
                assert!(state.microphone_prompt.is_none());
                assert!(launcher.is_file());
            }
            drop(state.worker.take());
            thread.join().unwrap();
        }
    }

    #[test]
    fn reduced_motion_restores_static_once_and_resumes_running_wallpaper() {
        let state = Arc::new((
            Mutex::new(AnimState {
                spinning: true,
                reduced_motion: false,
                closed: false,
            }),
            Condvar::new(),
        ));
        let worker_state = state.clone();
        let resting = TrayIcon::rgba(1, 1, vec![0; 4]);
        let icon = resting.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let mut first = true;
            run_tray_animator(worker_state.clone(), icon, |frame| {
                if first {
                    worker_state.0.lock().unwrap().reduced_motion = true;
                    first = false;
                }
                tx.send(frame).is_ok()
            })
        });
        let (lock, wake) = &*state;
        let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_ne!(next(), resting);
        assert_eq!(next(), resting);
        assert_eq!(
            rx.recv_timeout(SPIN_INTERVAL * 2),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        lock.lock().unwrap().reduced_motion = false;
        wake.notify_all();
        assert_ne!(next(), resting);
        lock.lock().unwrap().closed = true;
        wake.notify_all();
        worker.join().unwrap();
    }

    #[test]
    fn pending_playback_keeps_its_menu_item_but_disables_it() {
        for (playback, id, label) in [
            (Playback::Running, "pause", "Pause wallpaper"),
            (Playback::Paused, "resume", "Resume wallpaper"),
        ] {
            assert!(
                menu(playback, Quiet::Off, ScreensaverState::Enabled, false)
                    .contains(&TrayItem::action(id, label))
            );
            let pending = menu(playback, Quiet::Off, ScreensaverState::Enabled, true);
            assert!(pending.contains(&TrayItem::action(id, label).enabled(false)));
            assert!(pending.contains(&TrayItem::action("quit", "Quit Papertoy Desktop")));
        }
    }

    #[test]
    fn quiet_toggle_does_not_offer_resume_until_quiet_is_off() {
        let menu_on = menu(
            Playback::Paused,
            Quiet::On,
            ScreensaverState::Enabled,
            false,
        );
        assert!(menu_on.contains(&TrayItem::action("quiet", "Turn off Quiet mode")));
        assert!(menu_on.contains(&TrayItem::action("resume", "Resume wallpaper").enabled(false)));
        let pending = menu(Playback::Idle, Quiet::Off, ScreensaverState::Enabled, true);
        assert!(pending.contains(&TrayItem::action("quiet", "Turn on Quiet mode").enabled(false)));
    }

    #[test]
    fn screensaver_switch_precedes_quiet_and_is_independent_of_both_playback_and_quiet() {
        for (state, label) in [
            (ScreensaverState::Enabled, "Disable screensaver"),
            (ScreensaverState::Disabled, "Enable screensaver"),
            (ScreensaverState::Unavailable, "Disable screensaver"),
        ] {
            for pending in [false, true] {
                let switch = TrayItem::action("screensaver", label).enabled(!pending);
                let running = menu(Playback::Running, Quiet::Off, state, pending);
                assert_eq!(
                    running[1],
                    TrayItem::action("pause", "Pause wallpaper").enabled(!pending)
                );
                assert_eq!(running[2], switch);
                assert_eq!(
                    running[3],
                    TrayItem::action("quiet", "Turn on Quiet mode").enabled(!pending)
                );
                let paused = menu(Playback::Paused, Quiet::On, state, pending);
                assert_eq!(
                    paused[1],
                    TrayItem::action("resume", "Resume wallpaper").enabled(false)
                );
                assert_eq!(paused[2], switch);
                assert_eq!(
                    paused[3],
                    TrayItem::action("quiet", "Turn off Quiet mode").enabled(!pending)
                );
            }
        }
    }

    #[test]
    fn manual_screensaver_is_available_only_when_quiet_is_off() {
        for quiet in [Quiet::Off, Quiet::On, Quiet::Unavailable] {
            for pending in [false, true] {
                assert!(
                    menu(
                        Playback::Running,
                        quiet,
                        ScreensaverState::Disabled,
                        pending
                    )
                    .contains(
                        &TrayItem::action("screensaver-now", "Start screensaver now")
                            .enabled(quiet == Quiet::Off)
                    )
                );
            }
        }
    }

    #[test]
    fn embedded_icon_has_white_dots_on_transparency() {
        let icon = rune::image::png_rgba8(include_bytes!("art/papertoy-tray.png")).unwrap();
        assert_eq!((icon.width(), icon.height()), (24, 24));
        let pixels = icon.into_raw();
        assert_eq!(pixels[3], 0);
        assert!(pixels.chunks_exact(4).any(|p| p[3] >= 220));
        assert!(
            pixels
                .chunks_exact(4)
                .all(|p| p[3] == 0 || p[..3] == [255, 255, 255])
        );
    }

    #[test]
    fn a24_points_match_dodecahedron_vertices_and_edge_midpoints() {
        let pts = build_a24_points();
        assert_eq!(pts.len(), 50);
        assert_eq!(pts.iter().filter(|(_, v)| *v).count(), 20);
        assert_eq!(pts.iter().filter(|(_, v)| !*v).count(), 30);
    }

    #[test]
    fn all_spin_frames_have_white_dots_on_transparency_and_advance() {
        let pts = build_a24_points();
        let mut prev = None;
        for i in 0..SPIN_FRAMES {
            let phase = (RESTING_PHASE + (i as f64) / (SPIN_FRAMES as f64)).rem_euclid(1.0);
            let pixels = render_a24_frame(&pts, phase);
            assert_eq!(pixels.len(), TRAY_SIZE * TRAY_SIZE * 4);
            assert_eq!(
                pixels[3], 0,
                "frame {i} top-left corner must stay transparent"
            );
            assert!(
                pixels.chunks_exact(4).any(|p| p[3] >= 220),
                "frame {i} missing opaque foreground dots"
            );
            assert!(
                pixels
                    .chunks_exact(4)
                    .all(|p| p[3] == 0 || p[..3] == [255, 255, 255]),
                "frame {i} contains non-white RGB pixels"
            );
            if let Some(last) = prev.as_ref() {
                assert_ne!(
                    last, &pixels,
                    "frame {i} did not advance from previous frame"
                );
            }
            prev = Some(pixels);
        }
        let icon = rune::image::png_rgba8(include_bytes!("art/papertoy-tray.png")).unwrap();
        let static_icon = TrayIcon::rgba(icon.width(), icon.height(), icon.into_raw());
        let frames = build_spin_frames(&static_icon);
        assert_eq!(frames.len(), SPIN_FRAMES);
        assert_eq!(frames[0], static_icon);
        assert_ne!(frames[0], frames[1]);
    }
}
