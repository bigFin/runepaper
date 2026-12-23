// SPDX-License-Identifier: GPL-3.0-only
//! Procedural 7-act RunePaper dodecahedron <-> C60 buckyball UI emblem.
//!
//! Renders at 80x80 straight-alpha RGBA on a transparent background for exact
//! 2x HiDPI and alias-free 2x2 box downscaling at 40x40 in the Settings
//! toolbar. Sleeps on a Condvar with zero CPU or UI wakeups whenever the window
//! is closed, wallpaper playback is inactive/paused, Quiet mode is active, or
//! system reduced motion is enabled.
use crate::settings::Settings;
use rune::{AppHandle, Pixels};
use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const EMBLEM_SIZE: usize = 80;
pub(crate) const LOOP_DURATION_SECS: f64 = 18.0;
const FRAME_INTERVAL: Duration = Duration::from_millis(42); // ~24 FPS
const RESTING_PHASE: f64 = 12.0 / (90.0 * 6.0);

struct AnimState {
    active: bool,
    mounted: bool,
    reduced_motion: bool,
    dark: bool,
    closed: bool,
    generation: u64,
}

impl AnimState {
    fn should_run(&self) -> bool {
        !self.closed && self.active && self.mounted && !self.reduced_motion
    }
}

pub struct EmblemHandle {
    state: Arc<(Mutex<AnimState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl EmblemHandle {
    pub fn set_active(&self, active: bool) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_running = guard.should_run();
        if guard.active != active {
            guard.active = active;
            if guard.should_run() != was_running {
                guard.generation = guard.generation.wrapping_add(1);
                cvar.notify_all();
            }
        }
    }

    pub fn set_view_state(&self, mounted: bool, reduced_motion: bool, dark: bool) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_running = guard.should_run();
        let theme_changed = guard.dark != dark;
        if guard.mounted != mounted || guard.reduced_motion != reduced_motion || theme_changed {
            guard.mounted = mounted;
            guard.reduced_motion = reduced_motion;
            guard.dark = dark;
            if guard.should_run() != was_running || theme_changed {
                guard.generation = guard.generation.wrapping_add(1);
                cvar.notify_all();
            }
        }
    }

    pub fn is_generation_current(&self, generation: u64) -> bool {
        let (lock, _) = &*self.state;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.should_run() && guard.generation == generation
    }
}

impl Drop for EmblemHandle {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            guard.active = false;
            guard.generation = guard.generation.wrapping_add(1);
            cvar.notify_all();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Build the initial resting emblem texture and spawn its lazy background worker.
///
/// The geometry is constructed only once here (and handed to the worker if
/// needed), keeping `--tray-only` startup free of duplicate construction.
pub fn create(app: AppHandle<Settings>) -> (Pixels, Option<EmblemHandle>) {
    let geo = Geometry::new();
    let resting_dark = geo.render_frame(RESTING_PHASE, true);
    let pixels = Pixels::from_rgba(EMBLEM_SIZE as u32, EMBLEM_SIZE as u32, resting_dark.clone());

    let state = Arc::new((
        Mutex::new(AnimState {
            active: false,
            mounted: false,
            reduced_motion: false,
            dark: true,
            closed: false,
            generation: 0,
        }),
        Condvar::new(),
    ));
    let anim_state = Arc::clone(&state);
    let worker = thread::Builder::new()
        .name("papertoy-emblem".into())
        .spawn(move || run_emblem_loop(app, anim_state, geo, resting_dark))
        .inspect_err(|e| eprintln!("Papertoy emblem animator unavailable: {e}"))
        .ok();
    let handle = worker.map(|w| EmblemHandle {
        state,
        worker: Some(w),
    });
    (pixels, handle)
}

fn run_emblem_loop(
    app: AppHandle<Settings>,
    state: Arc<(Mutex<AnimState>, Condvar)>,
    geo: Geometry,
    resting_dark: Vec<u8>,
) {
    let slot: Arc<Mutex<Option<(Vec<u8>, Option<u64>)>>> = Default::default();
    let (lock, cvar) = &*state;
    let mut resting_light: Option<Vec<u8>> = None;
    let mut showing_resting = true;
    let mut last_resting_dark = true;
    let mut start: Option<Instant> = None;

    let publish = |rgba: Vec<u8>, anim_generation: Option<u64>| {
        if slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace((rgba, anim_generation))
            .is_none()
        {
            let slot = Arc::clone(&slot);
            app.update_if(move |s, _| {
                let next = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some((bytes, anim_gen)) = next {
                    s.apply_emblem_frame(bytes, anim_gen);
                }
                false
            });
        }
    };

    loop {
        let (generation, dark) = {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if guard.closed {
                    return;
                }
                if guard.should_run() {
                    break (guard.generation, guard.dark);
                }
                if !showing_resting || last_resting_dark != guard.dark {
                    let target_dark = guard.dark;
                    drop(guard);
                    let resting = if target_dark {
                        resting_dark.clone()
                    } else {
                        resting_light
                            .get_or_insert_with(|| geo.render_frame(RESTING_PHASE, false))
                            .clone()
                    };
                    publish(resting, None);
                    showing_resting = true;
                    last_resting_dark = target_dark;
                    start = None;
                    guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        };

        let origin = *start.get_or_insert_with(Instant::now);
        let elapsed = origin.elapsed().as_secs_f64();
        let phase = (RESTING_PHASE + elapsed / LOOP_DURATION_SECS).rem_euclid(1.0);
        let frame = geo.render_frame(phase, dark);

        // Verify the run predicate did not flip while rendering before queuing UI work.
        let still_current = {
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.should_run() && guard.generation == generation
        };
        if !still_current {
            continue;
        }
        publish(frame, Some(generation));
        showing_resting = false;

        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return;
        }
        if guard.should_run() && guard.generation == generation {
            let _ = cvar
                .wait_timeout(guard, FRAME_INTERVAL)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[derive(Clone, Copy)]
struct PentMorph {
    normal: [f64; 3],
    dodec_verts: [[f64; 3]; 5],
    c60_verts: [[f64; 3]; 5],
    twist_sign: f64,
    edge_is_twin: [bool; 5],
    vert_is_dup: [bool; 5],
}

#[derive(Clone)]
struct FaceCloud {
    normal: [f64; 3],
    center: [f64; 3],
    hinge: [f64; 3],
    dots: [([f64; 3], bool); 20],
    edge_is_twin: [bool; 5],
    vert_is_dup: [bool; 5],
}

pub(crate) struct Geometry {
    outer_pts: Vec<[f64; 3]>,
    inner_pts: Vec<[f64; 3]>,
    pent_morphs: Vec<PentMorph>,
    bridge_pairs: Vec<((usize, usize), (usize, usize))>,
    face_clouds: Vec<FaceCloud>,
}

// (is_jade, dz, sx, sy, r, depth_t, op_mul, insertion order)
type Dot = (bool, f64, f64, f64, f64, f64, f64, usize);

pub(crate) struct FrameScratch {
    dots: Vec<Dot>,
    fb: Vec<[f64; 4]>,
}

impl FrameScratch {
    pub(crate) fn new() -> Self {
        Self {
            // The largest act emits at most 12*5*4 face dots, 30*3
            // bridge dots and 80 inner shell dots (vertices + edge samples).
            dots: Vec::with_capacity(420),
            fb: vec![[0.0; 4]; EMBLEM_SIZE * EMBLEM_SIZE],
        }
    }
}

impl Geometry {
    pub(crate) fn new() -> Self {
        let (verts, edges) = build_dodecahedron();
        let faces = build_pentagon_faces(&verts);
        let outer_pts = sample_edge_points(&verts, &edges, 4, 1.0);
        let inner_pts = sample_edge_points(&verts, &edges, 3, 0.52);
        let (pent_morphs, bridge_pairs) = build_c60_morph_topology(&verts, &faces);
        let face_clouds = build_face_clouds(&verts, &faces);
        Self {
            outer_pts,
            inner_pts,
            pent_morphs,
            bridge_pairs,
            face_clouds,
        }
    }

    /// Render one 80x80 transparent straight-alpha RGBA frame of the 7-act seamless
    /// choreography loop (phase in [0, 1)).
    pub(crate) fn render_frame(&self, phase: f64, dark: bool) -> Vec<u8> {
        let mut rgba = vec![0; EMBLEM_SIZE * EMBLEM_SIZE * 4];
        self.render_into(phase, dark, &mut FrameScratch::new(), &mut rgba);
        rgba
    }

    pub(crate) fn render_into(
        &self,
        phase: f64,
        dark: bool,
        scratch: &mut FrameScratch,
        rgba: &mut [u8],
    ) {
        let size = EMBLEM_SIZE as f64;
        let half = size * 0.5;
        let theta = std::f64::consts::TAU * 6.0 * phase;
        let wx = 0.20 * theta.sin();
        let wz = 0.12 * theta.cos();

        let spin_outer = |p: [f64; 3]| {
            let p = rot_axis(p, [0.28, 0.93, 0.22], theta);
            rot_xyz(p, 0.34 + wx, 0.0, wz)
        };
        let spin_inner = |p: [f64; 3]| {
            let p = rot_axis(p, [-0.40, 0.85, -0.34], -theta);
            rot_xyz(p, -0.24 + wx, 0.0, -wz)
        };

        let (m_bucky, breathe) = if (0.07..=0.33).contains(&phase) {
            let u = (phase - 0.07) / 0.26;
            let m = if u < 0.28 {
                smoothstep(u / 0.28)
            } else if u < 0.72 {
                1.0
            } else {
                1.0 - smoothstep((u - 0.72) / 0.28)
            };
            (m, ease_pulse(u, 0.24, 0.76).powf(1.05))
        } else {
            (0.0, 0.0)
        };

        let cam_z = lerp(3.38, 3.88, m_bucky) + 0.16 * breathe;
        let focal = size * lerp(1.06, 1.10, m_bucky);
        let scale_to_px = size / 400.0;
        const DOT_BOOST: f64 = 1.16;

        let FrameScratch { dots, fb } = scratch;
        dots.clear();
        let mut push_dot =
            |is_jade: bool, p: [f64; 3], base_r: f64, depth_scale: f64, op_mul: f64| {
                let dz = (cam_z - p[2]).max(0.8);
                let sx = half + focal * p[0] / dz;
                let sy = half - focal * p[1] / dz;
                let d_near = cam_z - 1.08 * depth_scale;
                let d_far = cam_z + 1.08 * depth_scale;
                let depth_t = ((dz - d_near) / (d_far - d_near).max(0.2)).clamp(0.0, 1.0);
                let r = base_r * DOT_BOOST * scale_to_px * (cam_z / dz).powf(1.55);
                dots.push((is_jade, dz, sx, sy, r, depth_t, op_mul, dots.len()));
            };

        if m_bucky > 1e-4 {
            // Act 2: Dodecahedron -> C60 Buckyball 36-deg iris unzip + Hoberman breathe -> zip back.
            let bucky_scale = lerp(1.0, 1.18, m_bucky) * (1.0 + 0.13 * breathe);
            let hoberman_split = 0.10 * breathe;
            let mut cur_pents = [[[0.0; 3]; 5]; 12];
            for (a, pm) in self.pent_morphs.iter().enumerate() {
                for k in 0..5 {
                    let dv = pm.dodec_verts[k];
                    let cv = pm.c60_verts[k];
                    let d_n = v_dot(dv, pm.normal);
                    let d_in = v_sub(dv, v_mul(pm.normal, d_n));
                    let c_n = v_dot(cv, pm.normal);
                    let c_in = v_sub(cv, v_mul(pm.normal, c_n));

                    let d_in_rot = rot_axis(
                        d_in,
                        pm.normal,
                        m_bucky * pm.twist_sign * (std::f64::consts::PI / 5.0),
                    );
                    let r_d = v_len(d_in_rot);
                    let r_c = v_len(c_in);
                    let in_dir = v_mul(d_in_rot, 1.0 / r_d);

                    let cur_n = lerp(d_n, c_n, m_bucky) + hoberman_split;
                    let cur_r = lerp(r_d, r_c, m_bucky) * (1.0 - 0.05 * breathe);
                    cur_pents[a][k] = v_mul(
                        v_add(v_mul(pm.normal, cur_n), v_mul(in_dir, cur_r)),
                        bucky_scale,
                    );
                }
            }

            let vert_r = lerp(4.65, 3.25, m_bucky) * (1.0 + 0.08 * breathe);
            let edge_r = lerp(4.65, 2.55, m_bucky);
            let twin_fade = smoothstep(m_bucky / 0.28);

            for (a, pm) in self.pent_morphs.iter().enumerate() {
                let pts5 = &cur_pents[a];
                for k in 0..5 {
                    let twin_a = if pm.edge_is_twin[k] { twin_fade } else { 1.0 };
                    if twin_a < 0.02 {
                        continue;
                    }
                    let v_a = if pm.vert_is_dup[k] { twin_fade } else { 1.0 };
                    let p0 = pts5[k];
                    let p1 = pts5[(k + 1) % 5];
                    if v_a > 0.02 {
                        push_dot(false, spin_outer(p0), vert_r, bucky_scale, v_a);
                    }
                    for s in 1..=3 {
                        let t = (s as f64) * 0.25;
                        let pe = [
                            p0[0] + (p1[0] - p0[0]) * t,
                            p0[1] + (p1[1] - p0[1]) * t,
                            p0[2] + (p1[2] - p0[2]) * t,
                        ];
                        push_dot(false, spin_outer(pe), edge_r, bucky_scale, twin_a);
                    }
                }
            }

            let bridge_a = smoothstep((m_bucky - 0.08) / 0.35);
            if bridge_a > 0.02 {
                for &((a, ka), (b, kb)) in &self.bridge_pairs {
                    let p0 = cur_pents[a][ka];
                    let p1 = cur_pents[b][kb];
                    for s in 1..=3 {
                        let t = (s as f64) * 0.25;
                        let pe = [
                            p0[0] + (p1[0] - p0[0]) * t,
                            p0[1] + (p1[1] - p0[1]) * t,
                            p0[2] + (p1[2] - p0[2]) * t,
                        ];
                        push_dot(false, spin_outer(pe), edge_r * 0.96, bucky_scale, bridge_a);
                    }
                }
            }

            let core_scale = lerp(1.0, 1.44, m_bucky) * (1.0 + 0.20 * breathe);
            let core_r = lerp(3.00, 2.50, m_bucky) * (1.0 + 0.14 * breathe);
            for &[x, y, z] in &self.inner_pts {
                let l = (x * x + y * y + z * z).sqrt();
                let sx = (x / l) * 0.52;
                let sy = (y / l) * 0.52;
                let sz = (z / l) * 0.52;
                let p = [
                    lerp(x, sx, 0.65 * m_bucky) * core_scale,
                    lerp(y, sy, 0.65 * m_bucky) * core_scale,
                    lerp(z, sz, 0.65 * m_bucky) * core_scale,
                ];
                push_dot(true, spin_inner(p), core_r, 0.56 * core_scale, 1.0);
            }
        } else if phase > 0.33 && phase < 0.46 {
            // Act 3: Inside-Out Shell Swap (scales inner_pts seamlessly from 1.0x -> 1/0.52x so boundaries match).
            let swap = ease_pulse(phase, 0.33, 0.46);
            let s_white = lerp(1.0, 0.52, swap);
            let s_jade = lerp(1.0, 1.0 / 0.52, swap);
            let r_white = lerp(4.65, 3.00, swap);
            let r_jade = lerp(3.00, 4.65, swap);
            for &p in &self.outer_pts {
                push_dot(
                    false,
                    spin_outer(v_mul(p, s_white)),
                    r_white,
                    s_white.max(0.56),
                    1.0,
                );
            }
            for &p in &self.inner_pts {
                push_dot(
                    true,
                    spin_inner(v_mul(p, s_jade)),
                    r_jade,
                    (0.56 * s_jade).max(0.56),
                    1.0,
                );
            }
        } else if (0.46..0.57).contains(&phase) {
            // Act 4: Elastic Torsion Twist.
            let u = (phase - 0.46) / 0.11;
            let env = (std::f64::consts::PI * u).sin().powf(1.1);
            let twist_amp = 1.45 * (std::f64::consts::TAU * u).sin() * env;
            for &[x, y, z] in &self.outer_pts {
                let (sa, ca) = (twist_amp * y).sin_cos();
                let tx = x * ca - z * sa;
                let tz = x * sa + z * ca;
                let pinch = 1.0 - 0.13 * (twist_amp * twist_amp / 2.1) * (1.0 - y.abs().min(1.0));
                let p = [tx * pinch, y * (1.0 + 0.07 * twist_amp.abs()), tz * pinch];
                push_dot(false, spin_outer(p), 4.65, 1.0, 1.0);
            }
            for &[x, y, z] in &self.inner_pts {
                let (sa, ca) = (-1.6 * twist_amp * (y / 0.52)).sin_cos();
                let p = [x * ca - z * sa, y, x * sa + z * ca];
                push_dot(true, spin_inner(p), 3.00, 0.56, 1.0);
            }
        } else if (0.57..0.70).contains(&phase) {
            // Act 5: Pentagon Petal Bloom.
            let bloom = ease_pulse(phase, 0.57, 0.70).powf(1.15);
            let tilt = 0.62 * bloom;
            let radial = 0.22 * bloom;
            let fscale = 1.0 - 0.10 * bloom;
            let overall = 1.0 - 0.07 * bloom;
            let twin_fade = smoothstep(bloom / 0.25);

            for fc in &self.face_clouds {
                for k in 0..5 {
                    let twin_a = if fc.edge_is_twin[k] { twin_fade } else { 1.0 };
                    if twin_a < 0.02 {
                        continue;
                    }
                    for s in 0..4 {
                        let (pt, is_v) = fc.dots[k * 4 + s];
                        let a = if s == 0 && fc.vert_is_dup[k] {
                            twin_fade
                        } else {
                            twin_a
                        };
                        if a < 0.02 {
                            continue;
                        }
                        let loc = v_mul(v_sub(pt, fc.center), fscale);
                        let loc = rot_axis(loc, fc.hinge, tilt);
                        let p = v_mul(
                            v_add(v_add(fc.center, loc), v_mul(fc.normal, radial)),
                            overall,
                        );
                        let br = lerp(4.65, if is_v { 3.95 } else { 3.45 }, bloom);
                        push_dot(false, spin_outer(p), br, 1.05, a);
                    }
                }
            }
            let cs = lerp(1.0, 1.32, bloom);
            let cr = lerp(3.00, 3.60, bloom);
            for &p in &self.inner_pts {
                push_dot(true, spin_inner(v_mul(p, cs)), cr, 0.68, 1.0);
            }
        } else if (0.70..0.81).contains(&phase) {
            // Act 6: Latitude Pulse Ripple.
            let u = (phase - 0.70) / 0.11;
            let env = ease_pulse(phase, 0.70, 0.81);
            let wphase = std::f64::consts::TAU * 2.0 * u;
            for &p in &self.outer_pts {
                let w = (3.6 * p[1] - wphase).sin() * env;
                let rad = 1.0 + 0.14 * w;
                let br = 4.65 + 1.50 * w.max(0.0);
                push_dot(false, spin_outer(v_mul(p, rad)), br, 1.06, 1.0);
            }
            for &p in &self.inner_pts {
                let w = (4.2 * (p[1] / 0.52) + wphase).sin() * env;
                let rad = 1.0 + 0.18 * w;
                let br = 3.00 + 1.05 * w.max(0.0);
                push_dot(true, spin_inner(v_mul(p, rad)), br, 0.62, 1.0);
            }
        } else if (0.81..0.93).contains(&phase) {
            // Act 7: Accordion Mandala Crush.
            let crush = ease_pulse(phase, 0.81, 0.93).powf(1.3);
            let z_scale = lerp(1.0, 0.07, crush);
            let xy_flare = lerp(1.0, 1.15, crush);
            let core_xy = xy_flare * lerp(1.0, 1.14, crush);
            for &p in &self.outer_pts {
                let q = spin_outer(p);
                let q = [q[0] * xy_flare, q[1] * xy_flare, q[2] * z_scale];
                push_dot(false, q, lerp(4.65, 3.95, crush), 1.0, 1.0);
            }
            for &p in &self.inner_pts {
                let q = spin_inner(p);
                let q = [q[0] * core_xy, q[1] * core_xy, q[2] * z_scale];
                push_dot(
                    true,
                    q,
                    lerp(3.00, 3.45, crush),
                    lerp(0.56, 0.60, crush),
                    1.0,
                );
            }
        } else {
            // Acts 1 & 8: Classic Counter-Spin.
            for &p in &self.outer_pts {
                push_dot(false, spin_outer(p), 4.65, 1.0, 1.0);
            }
            for &p in &self.inner_pts {
                push_dot(true, spin_inner(p), 3.00, 0.56, 1.0);
            }
        }

        // Preserve the original stable painter order without sort scratch allocations.
        dots.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.7.cmp(&b.7)));

        // Porter-Duff source-over accumulation in premultiplied RGBA over pure transparency.
        fb.fill([0.0; 4]);
        let (outer_near, outer_far, jade_near, jade_far) = if dark {
            (
                [255.0, 255.0, 255.0],
                [154.0, 174.0, 184.0],
                [152.0, 240.0, 216.0],
                [48.0, 128.0, 108.0],
            )
        } else {
            (
                [17.0, 28.0, 24.0],
                [72.0, 92.0, 84.0],
                [0.0, 125.0, 104.0],
                [52.0, 134.0, 116.0],
            )
        };

        for &(is_jade, _, cx, cy, r, depth_t, op_mul, _) in dots.iter() {
            let (col, base_op) = if is_jade {
                (
                    lerp_rgb(jade_near, jade_far, depth_t),
                    lerp(0.94, 0.28, depth_t.powf(1.1)) * op_mul,
                )
            } else {
                (
                    lerp_rgb(outer_near, outer_far, depth_t.powf(0.9)),
                    lerp(0.98, 0.22, depth_t.powf(1.25)) * op_mul,
                )
            };
            if base_op <= 0.004 {
                continue;
            }
            let x0 = (cx - r - 1.0).floor().max(0.0) as usize;
            let x1 = (cx + r + 1.0).ceil().min(size) as usize;
            let y0 = (cy - r - 1.0).floor().max(0.0) as usize;
            let y1 = (cy + r + 1.0).ceil().min(size) as usize;
            for py in y0..y1 {
                let dy = (py as f64 + 0.5) - cy;
                for px in x0..x1 {
                    let dx = (px as f64 + 0.5) - cx;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let cov = ((r + 0.65 - dist) / 1.30).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let a = cov * base_op;
                        let inv = 1.0 - a;
                        let dst = &mut fb[py * EMBLEM_SIZE + px];
                        dst[0] = col[0] * a + dst[0] * inv;
                        dst[1] = col[1] * a + dst[1] * inv;
                        dst[2] = col[2] * a + dst[2] * inv;
                        dst[3] = a + dst[3] * inv;
                    }
                }
            }
        }

        // Convert premultiplied accumulator to straight-alpha RGBA8 for Rune Pixels.
        rgba.fill(0);
        for (i, px) in fb.iter().enumerate() {
            let a = px[3].clamp(0.0, 1.0);
            let a_u8 = (a * 255.0).round() as u8;
            if a_u8 > 0 && a > 1e-6 {
                let off = i * 4;
                rgba[off] = (px[0] / a).clamp(0.0, 255.0).round() as u8;
                rgba[off + 1] = (px[1] / a).clamp(0.0, 255.0).round() as u8;
                rgba[off + 2] = (px[2] / a).clamp(0.0, 255.0).round() as u8;
                rgba[off + 3] = a_u8;
            }
        }
    }
}

fn build_dodecahedron() -> (Vec<[f64; 3]>, Vec<(usize, usize)>) {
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
    let mut edges = Vec::with_capacity(30);
    for i in 0..verts.len() {
        for j in (i + 1)..verts.len() {
            if (v_len(v_sub(verts[i], verts[j])) - edge_len).abs() < 1e-4 {
                edges.push((i, j));
            }
        }
    }
    (verts, edges)
}

fn sample_edge_points(
    verts: &[[f64; 3]],
    edges: &[(usize, usize)],
    steps: usize,
    scale: f64,
) -> Vec<[f64; 3]> {
    let mut pts = Vec::with_capacity(verts.len() + edges.len() * (steps - 1));
    for &v in verts {
        pts.push(v_mul(v, scale));
    }
    for &(i, j) in edges {
        let a = verts[i];
        let b = verts[j];
        for k in 1..steps {
            let t = (k as f64) / (steps as f64);
            pts.push([
                (a[0] + (b[0] - a[0]) * t) * scale,
                (a[1] + (b[1] - a[1]) * t) * scale,
                (a[2] + (b[2] - a[2]) * t) * scale,
            ]);
        }
    }
    pts
}

fn build_pentagon_faces(verts: &[[f64; 3]]) -> Vec<([f64; 3], [f64; 3], [usize; 5])> {
    let phi = (1.0 + 5.0_f64.sqrt()) * 0.5;
    let mut raw_normals = Vec::with_capacity(12);
    for sy in [-1.0, 1.0] {
        for sz in [-1.0, 1.0] {
            raw_normals.push([0.0, sy * phi, sz]);
        }
    }
    for sx in [-1.0, 1.0] {
        for sz in [-1.0, 1.0] {
            raw_normals.push([sx, 0.0, sz * phi]);
        }
    }
    for sx in [-1.0, 1.0] {
        for sy in [-1.0, 1.0] {
            raw_normals.push([sx * phi, sy, 0.0]);
        }
    }

    let mut faces = Vec::with_capacity(12);
    for raw in raw_normals {
        let n = v_norm(raw);
        let mut indices: Vec<usize> = (0..verts.len()).collect();
        indices.sort_by(|&a, &b| v_dot(verts[b], n).total_cmp(&v_dot(verts[a], n)));
        let mut fv = [indices[0], indices[1], indices[2], indices[3], indices[4]];

        let ref_v = if n[0].abs() < 0.8 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let u = v_norm(v_cross(ref_v, n));
        let w = v_cross(n, u);
        fv.sort_by(|&a, &b| {
            let aa = v_dot(verts[a], w).atan2(v_dot(verts[a], u));
            let ab = v_dot(verts[b], w).atan2(v_dot(verts[b], u));
            aa.total_cmp(&ab)
        });

        let mut center = [0.0; 3];
        for &idx in &fv {
            center[0] += verts[idx][0] * 0.2;
            center[1] += verts[idx][1] * 0.2;
            center[2] += verts[idx][2] * 0.2;
        }
        faces.push((n, center, fv));
    }
    faces
}

fn quantize(p: [f64; 3]) -> (i64, i64, i64) {
    (
        (p[0] * 500.0).round() as i64,
        (p[1] * 500.0).round() as i64,
        (p[2] * 500.0).round() as i64,
    )
}

fn build_c60_morph_topology(
    verts: &[[f64; 3]],
    faces: &[([f64; 3], [f64; 3], [usize; 5])],
) -> (Vec<PentMorph>, Vec<((usize, usize), (usize, usize))>) {
    let normals: Vec<[f64; 3]> = faces.iter().map(|f| f.0).collect();
    let target_cos = 1.0 / 5.0_f64.sqrt();
    let mut adj = vec![Vec::new(); 12];
    for i in 0..12 {
        for j in (i + 1)..12 {
            if (v_dot(normals[i], normals[j]) - target_cos).abs() < 1e-3 {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
    }

    let mut pent_morphs = Vec::with_capacity(12);
    let mut ab_to_corner = [[usize::MAX; 12]; 12];
    let mut seen_mid = HashSet::new();
    let mut seen_vert = HashSet::new();

    for a in 0..12 {
        let (n_a, _, fv) = faces[a];
        let mut dodec_v = [[0.0; 3]; 5];
        for k in 0..5 {
            dodec_v[k] = verts[fv[k]];
        }
        let c60_by_nb: Vec<(usize, [f64; 3])> = adj[a]
            .iter()
            .map(|&b| (b, v_norm(v_add(v_mul(n_a, 2.0), normals[b]))))
            .collect();

        let mut best_sign = 1.0;
        let mut best_dot = -2.0;
        for sign in [1.0, -1.0] {
            let cand = rot_axis(dodec_v[0], n_a, sign * std::f64::consts::PI / 5.0);
            let mx = c60_by_nb
                .iter()
                .map(|(_, p)| v_dot(cand, *p))
                .fold(-2.0_f64, f64::max);
            if mx > best_dot {
                best_dot = mx;
                best_sign = sign;
            }
        }

        let mut c60_ordered = [[0.0; 3]; 5];
        let mut used = [false; 12];
        for k in 0..5 {
            let target = rot_axis(dodec_v[k], n_a, best_sign * std::f64::consts::PI / 5.0);
            let &(best_b, best_p) = c60_by_nb
                .iter()
                .filter(|&&(b, _)| !used[b])
                .max_by(|(_, p1), (_, p2)| v_dot(target, *p1).total_cmp(&v_dot(target, *p2)))
                .unwrap();
            used[best_b] = true;
            c60_ordered[k] = best_p;
            ab_to_corner[a][best_b] = k;
        }

        let mut edge_is_twin = [false; 5];
        let mut vert_is_dup = [false; 5];
        for k in 0..5 {
            let k2 = (k + 1) % 5;
            let mid = quantize(v_add(dodec_v[k], dodec_v[k2]));
            edge_is_twin[k] = !seen_mid.insert(mid);
            vert_is_dup[k] = !seen_vert.insert(quantize(dodec_v[k]));
        }

        pent_morphs.push(PentMorph {
            normal: n_a,
            dodec_verts: dodec_v,
            c60_verts: c60_ordered,
            twist_sign: best_sign,
            edge_is_twin,
            vert_is_dup,
        });
    }

    let mut bridge_pairs = Vec::with_capacity(30);
    for a in 0..12 {
        for &b in &adj[a] {
            if a < b {
                bridge_pairs.push(((a, ab_to_corner[a][b]), (b, ab_to_corner[b][a])));
            }
        }
    }
    (pent_morphs, bridge_pairs)
}

fn build_face_clouds(
    verts: &[[f64; 3]],
    faces: &[([f64; 3], [f64; 3], [usize; 5])],
) -> Vec<FaceCloud> {
    let mut seen_mid = HashSet::new();
    let mut seen_vert = HashSet::new();
    let mut clouds = Vec::with_capacity(12);

    for &(n, center, fv) in faces {
        let h_len = (n[2] * n[2] + n[0] * n[0]).sqrt();
        let hinge = if h_len > 1e-4 {
            [n[2] / h_len, 0.0, -n[0] / h_len]
        } else {
            [1.0, 0.0, 0.0]
        };

        let mut dots = [([0.0; 3], false); 20];
        let mut edge_is_twin = [false; 5];
        let mut vert_is_dup = [false; 5];
        for k in 0..5 {
            let v0 = verts[fv[k]];
            let v1 = verts[fv[(k + 1) % 5]];
            edge_is_twin[k] = !seen_mid.insert(quantize(v_add(v0, v1)));
            vert_is_dup[k] = !seen_vert.insert(quantize(v0));
            for s in 0..4 {
                let t = (s as f64) * 0.25;
                let p = [
                    v0[0] + (v1[0] - v0[0]) * t,
                    v0[1] + (v1[1] - v0[1]) * t,
                    v0[2] + (v1[2] - v0[2]) * t,
                ];
                dots[k * 4 + s] = (p, s == 0);
            }
        }
        clouds.push(FaceCloud {
            normal: n,
            center,
            hinge,
            dots,
            edge_is_twin,
            vert_is_dup,
        });
    }
    clouds
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn lerp_rgb(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        lerp(a[0], b[0], t),
        lerp(a[1], b[1], t),
        lerp(a[2], b[2], t),
    ]
}

fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_pulse(phase: f64, start: f64, end: f64) -> f64 {
    if phase <= start || phase >= end {
        return 0.0;
    }
    let u = (phase - start) / (end - start);
    0.5 - 0.5 * (std::f64::consts::TAU * u).cos()
}

fn v_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn v_len(a: [f64; 3]) -> f64 {
    v_dot(a, a).sqrt()
}

fn v_norm(a: [f64; 3]) -> [f64; 3] {
    let l = v_len(a);
    [a[0] / l, a[1] / l, a[2] / l]
}

fn v_add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn v_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn v_mul(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn v_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn rot_axis(p: [f64; 3], axis: [f64; 3], rad: f64) -> [f64; 3] {
    let a = v_norm(axis);
    let (s, c) = rad.sin_cos();
    let dot = v_dot(a, p);
    let cr = v_cross(a, p);
    [
        p[0] * c + cr[0] * s + a[0] * dot * (1.0 - c),
        p[1] * c + cr[1] * s + a[1] * dot * (1.0 - c),
        p[2] * c + cr[2] * s + a[2] * dot * (1.0 - c),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c60_topology_has_exact_uniform_edge_lengths() {
        let geo = Geometry::new();
        assert_eq!(geo.pent_morphs.len(), 12);
        assert_eq!(geo.bridge_pairs.len(), 30);

        let expected_pent = v_len(v_sub(
            geo.pent_morphs[0].c60_verts[0],
            geo.pent_morphs[0].c60_verts[1],
        ));
        for pm in &geo.pent_morphs {
            for k in 0..5 {
                let d = v_len(v_sub(pm.c60_verts[k], pm.c60_verts[(k + 1) % 5]));
                assert!((d - expected_pent).abs() < 1e-5);
            }
        }
        for &((a, ka), (b, kb)) in &geo.bridge_pairs {
            let d = v_len(v_sub(
                geo.pent_morphs[a].c60_verts[ka],
                geo.pent_morphs[b].c60_verts[kb],
            ));
            assert!((d - expected_pent).abs() < 1e-4);
        }
    }

    #[test]
    fn all_seven_acts_render_valid_distinct_transparent_frames() {
        let geo = Geometry::new();
        let phases = [0.02, 0.20, 0.39, 0.51, 0.63, 0.75, 0.87];
        for dark in [true, false] {
            let mut prev: Option<Vec<u8>> = None;
            for &phase in &phases {
                let rgba = geo.render_frame(phase, dark);
                assert_eq!(rgba.len(), EMBLEM_SIZE * EMBLEM_SIZE * 4);
                // Entire 1px perimeter must stay transparent (no opaque tile, no edge clipping).
                for i in 0..EMBLEM_SIZE {
                    for &(x, y) in &[(i, 0), (i, EMBLEM_SIZE - 1), (0, i), (EMBLEM_SIZE - 1, i)] {
                        let a = rgba[(y * EMBLEM_SIZE + x) * 4 + 3];
                        assert_eq!(
                            a, 0,
                            "dark={dark} act at phase {phase} clipped perimeter pixel ({x},{y}) with alpha {a}"
                        );
                    }
                }
                // Must contain opaque foreground outer dots and Osaka Jade accents.
                if dark {
                    assert!(
                        rgba.chunks_exact(4)
                            .any(|p| p[3] > 200 && p[0] > 180 && p[1] > 180 && p[2] > 180),
                        "dark act at phase {phase} missing bright white/silver dots"
                    );
                } else {
                    assert!(
                        rgba.chunks_exact(4)
                            .any(|p| p[3] > 150 && p[0] < 80 && p[1] < 95 && p[2] < 90),
                        "light act at phase {phase} missing dark ink outer dots"
                    );
                }
                assert!(
                    rgba.chunks_exact(4)
                        .any(|p| p[3] > 120 && p[1] > p[0].saturating_add(25)),
                    "dark={dark} act at phase {phase} missing Osaka Jade dots"
                );
                if let Some(last) = prev.as_ref() {
                    assert_ne!(
                        last, &rgba,
                        "dark={dark} act at phase {phase} matched previous frame"
                    );
                }
                prev = Some(rgba);
            }
        }
    }

    #[test]
    fn act_boundaries_are_visually_continuous() {
        let geo = Geometry::new();
        let mean_diff = |a: &[u8], b: &[u8]| -> f64 {
            a.chunks_exact(4)
                .zip(b.chunks_exact(4))
                .map(|(x, y)| {
                    let xa = x[3] as f64 / 255.0;
                    let ya = y[3] as f64 / 255.0;
                    (x[0] as f64 * xa - y[0] as f64 * ya).abs()
                        + (x[1] as f64 * xa - y[1] as f64 * ya).abs()
                        + (x[2] as f64 * xa - y[2] as f64 * ya).abs()
                        + (x[3] as f64 - y[3] as f64).abs()
                })
                .sum::<f64>()
                / (a.len() as f64)
        };
        let dt = 0.0002;
        for &boundary in &[0.07, 0.33, 0.46, 0.57, 0.70, 0.81, 0.93] {
            let prev = geo.render_frame(boundary - 3.0 * dt, true);
            let before = geo.render_frame(boundary - dt, true);
            let after = geo.render_frame(boundary + dt, true);
            let baseline = mean_diff(&prev, &before).max(0.25);
            let cross = mean_diff(&before, &after);
            assert!(
                cross <= baseline * 1.6 + 0.35,
                "discontinuity at boundary {boundary}: cross={cross:.3}, baseline={baseline:.3}"
            );
        }
    }

    #[test]
    fn run_predicate_bumps_generation_on_reduced_motion_and_unmount() {
        let state = Arc::new((
            Mutex::new(AnimState {
                active: false,
                mounted: false,
                reduced_motion: false,
                dark: true,
                closed: false,
                generation: 0,
            }),
            Condvar::new(),
        ));
        let handle = EmblemHandle {
            state: Arc::clone(&state),
            worker: None,
        };
        assert!(!handle.is_generation_current(0));
        handle.set_active(true);
        // Not mounted yet -> still parked (no generation bump).
        assert!(!handle.is_generation_current(0));
        handle.set_view_state(true, false, true);
        assert!(handle.is_generation_current(1));
        // Enabling reduced motion invalidates generation 1 immediately.
        handle.set_view_state(true, true, true);
        assert!(!handle.is_generation_current(1));
        assert!(!handle.is_generation_current(2));
        // Disabling reduced motion resumes cleanly under generation 3.
        handle.set_view_state(true, false, true);
        assert!(handle.is_generation_current(3));
        // Compact unmount parks under generation 4 without touching active.
        handle.set_view_state(false, false, true);
        assert!(!handle.is_generation_current(3));
        assert!(!handle.is_generation_current(4));
        // Re-mounting resumes under generation 5.
        handle.set_view_state(true, false, true);
        assert!(handle.is_generation_current(5));
        // Switching theme bumps generation to 6 while staying active.
        handle.set_view_state(true, false, false);
        assert!(!handle.is_generation_current(5));
        assert!(handle.is_generation_current(6));
    }
}
