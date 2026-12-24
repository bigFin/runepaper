// SPDX-License-Identifier: GPL-3.0-only
//! A job-local, premultiplied overlay for the offline RGBA stream.
use crate::emblem::{EMBLEM_SIZE, FrameScratch, Geometry, LOOP_DURATION_SECS};

type Pixel = [u8; 4];
const SAMPLES: usize = 4;

/// Flatten PaperToy's offline RGBA over an opaque backdrop. The pinned
/// renderer's final shader scales RGB by the global opacity (1 for export),
/// not by the individual fragment's alpha. Premultiply each partially
/// transparent pixel here so its RGB contributes only in proportion to alpha.
pub(crate) fn composite_background(frame: &mut [u8], background: &[u8]) {
    debug_assert_eq!(frame.len(), background.len());
    for (shader, bg) in frame.chunks_exact_mut(4).zip(background.chunks_exact(4)) {
        match shader[3] {
            255 => (),
            0 => shader.copy_from_slice(bg),
            alpha => {
                let alpha = u16::from(alpha);
                for c in 0..3 {
                    shader[c] = over_opaque(u16::from(shader[c]) * alpha, bg[c], 255 - alpha);
                }
                shader[3] = 255;
            }
        }
    }
}

// Keep the premultiplied source in 255ths to round only once.
fn over_opaque(premultiplied: u16, backdrop: u8, inverse_alpha: u16) -> u8 {
    ((premultiplied + u16::from(backdrop) * inverse_alpha + 127) / 255) as u8
}

#[test]
fn premultiplied_shader_over_background() {
    assert_eq!(over_opaque(96 * 255, 100, 127), 146);
    let mut shader = [255, 10, 30, 0, 192, 64, 0, 128, 1, 2, 3, 255];
    let bg = [100, 200, 75, 255].repeat(3);
    composite_background(&mut shader, &bg);
    assert_eq!(shader, [100, 200, 75, 255, 146, 132, 37, 255, 1, 2, 3, 255]);
}

pub(crate) struct Watermark {
    stride: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    icon_x: usize,
    icon_y: usize,
    icon: usize,
    pill: Vec<Pixel>,
    geometry: Geometry,
    scratch: FrameScratch,
    emblem: [u8; EMBLEM_SIZE * EMBLEM_SIZE * 4],
}

impl Watermark {
    pub(crate) fn new(width: usize, height: usize) -> Self {
        // Presets have 1080 or 1440 short sides. Keep the same visual weight
        // on vertical exports without letting the pill grow with a wide canvas.
        let scale = (width.min(height) as f64 / 1080.0).clamp(0.75, 1.4);
        let px = |base: f64| (base * scale).round() as usize;
        let icon = px(50.0);
        let icon_x = px(8.0);
        let pill_height = px(60.0);
        let icon_y = (pill_height - icon) / 2;
        let text_x = icon_x + icon + px(4.0);
        let em = 1.8 * scale;
        let text_width = WORDMARK.iter().map(|glyph| glyph.advance).sum::<f64>() * em;
        let pill_width = text_x + text_width.ceil() as usize + px(14.0);
        let margin = px(24.0);
        let mut pill = vec![[0; 4]; pill_width * pill_height];
        let radius = pill_height as f64 * 0.5;
        for (i, pixel) in pill.iter_mut().enumerate() {
            let x = (i % pill_width) as f64 + 0.5;
            let y = (i / pill_width) as f64 + 0.5;
            let dx = x - x.clamp(radius, pill_width as f64 - radius);
            let distance = dx.hypot(y - radius) - radius;
            let coverage = aa(distance);
            let border = coverage - aa(distance + 1.0);
            *pixel = premultiply([12, 14, 18], coverage * 0.62);
            over(pixel, premultiply([255; 3], border * 0.16));
        }
        let top = radius - 6.5 * em;
        let mut origin = text_x as f64;
        for glyph in WORDMARK {
            for y in (top - em).floor() as usize..(top + 14.0 * em).ceil() as usize {
                for x in
                    (origin - em).floor() as usize..(origin + glyph.advance * em).ceil() as usize
                {
                    let coverage =
                        glyph.coverage((x as f64 - origin) / em, (y as f64 - top) / em, em);
                    over(
                        &mut pill[y * pill_width + x],
                        premultiply([249, 251, 250], coverage),
                    );
                }
            }
            origin += glyph.advance * em;
        }
        Self {
            stride: width * 4,
            x: width - pill_width - margin,
            y: height - pill_height - margin,
            width: pill_width,
            height: pill_height,
            icon_x,
            icon_y,
            icon,
            pill,
            geometry: Geometry::new(),
            scratch: FrameScratch::new(),
            emblem: [0; EMBLEM_SIZE * EMBLEM_SIZE * 4],
        }
    }

    pub(crate) fn composite(&mut self, frame: &mut [u8], frame_idx: usize, fps: u8) {
        let phase = ((frame_idx as f64 / fps as f64) % LOOP_DURATION_SECS) / LOOP_DURATION_SECS;
        self.geometry
            .render_into(phase, true, &mut self.scratch, &mut self.emblem);
        for y in 0..self.height {
            let first = (self.y + y) * self.stride + self.x * 4;
            let row = &mut frame[first..first + self.width * 4];
            for (x, dest) in row.chunks_exact_mut(4).enumerate() {
                let mut src = self.pill[y * self.width + x];
                if (self.icon_x..self.icon_x + self.icon).contains(&x)
                    && (self.icon_y..self.icon_y + self.icon).contains(&y)
                {
                    over(&mut src, self.sample(x - self.icon_x, y - self.icon_y));
                }
                if src[3] == 0 {
                    continue;
                }
                let remaining = 255 - u32::from(src[3]);
                let alpha = u32::from(dest[3]);
                let out_alpha = u32::from(src[3]) * 255 + alpha * remaining;
                for c in 0..3 {
                    // Preserve the legacy watermark-only path. With a background
                    // the frame is already opaque, and the same math applies.
                    let color =
                        u32::from(src[c]) * 255 * 255 + u32::from(dest[c]) * alpha * remaining;
                    dest[c] = ((color + out_alpha / 2) / out_alpha) as u8;
                }
                dest[3] = ((out_alpha + 127) / 255) as u8;
            }
        }
    }

    /// Exact area/box resampling. Weight in premultiplied space so transparent
    /// pixels cannot darken the tiny lit dots when the 80px image is reduced.
    fn sample(&self, x: usize, y: usize) -> Pixel {
        let (left, right) = (x * EMBLEM_SIZE, (x + 1) * EMBLEM_SIZE);
        let (top, bottom) = (y * EMBLEM_SIZE, (y + 1) * EMBLEM_SIZE);
        let mut sum = [0; 4];
        for sy in top / self.icon..bottom.div_ceil(self.icon) {
            let dy = bottom.min((sy + 1) * self.icon) - top.max(sy * self.icon);
            for sx in left / self.icon..right.div_ceil(self.icon) {
                let dx = right.min((sx + 1) * self.icon) - left.max(sx * self.icon);
                let i = (sy * EMBLEM_SIZE + sx) * 4;
                let a = self.emblem[i + 3] as usize * dx * dy;
                for (c, value) in sum[..3].iter_mut().enumerate() {
                    *value += self.emblem[i + c] as usize * a;
                }
                sum[3] += a * 255;
            }
        }
        let area = EMBLEM_SIZE * EMBLEM_SIZE * 255;
        sum.map(|value| ((value + area / 2) / area) as u8)
    }
}

fn aa(distance: f64) -> f64 {
    (0.5 - distance).clamp(0.0, 1.0)
}

fn premultiply(rgb: [u8; 3], alpha: f64) -> Pixel {
    [rgb[0], rgb[1], rgb[2], 255].map(|v| (f64::from(v) * alpha).round() as u8)
}

fn over(dest: &mut Pixel, src: Pixel) {
    let inverse = u16::from(255 - src[3]);
    for (d, s) in dest.iter_mut().zip(src) {
        *d = s + ((u16::from(*d) * inverse + 127) / 255) as u8;
    }
}

type Point = (f64, f64);

struct Glyph {
    advance: f64,
    strokes: &'static [&'static [Point]],
}

impl Glyph {
    fn coverage(&self, x: f64, y: f64, em: f64) -> f64 {
        let inside = |x: f64, y: f64| {
            self.strokes.iter().any(|stroke| {
                stroke.windows(2).any(|edge| {
                    let [(ax, ay), (bx, by)] = [edge[0], edge[1]];
                    let (dx, dy) = (bx - ax, by - ay);
                    let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                    let (u, v) = (x - ax - t * dx, y - ay - t * dy);
                    u * u + v * v <= 0.63_f64.powi(2)
                })
            })
        };
        let mut hits = 0;
        for sy in 0..SAMPLES {
            for sx in 0..SAMPLES {
                let step = |i| (i as f64 + 0.5) / (SAMPLES as f64 * em);
                hits += usize::from(inside(x + step(sx), y + step(sy)));
            }
        }
        hits as f64 / (SAMPLES * SAMPLES) as f64
    }
}

// Rounded monoline lettering. Coordinates share a 0 cap line, 3 x-height,
// 10 baseline, and 13 descender. The eight bespoke glyphs are not a font asset.
const BOWL: &[Point] = &[
    (1., 10.),
    (1., 0.),
    (4.3, 0.),
    (5.8, 0.4),
    (6.7, 1.3),
    (7., 2.6),
    (6.7, 3.9),
    (5.8, 4.8),
    (4.3, 5.2),
    (1., 5.2),
];
const E: Glyph = Glyph {
    advance: 8.,
    strokes: &[&[
        (1., 6.3),
        (6.6, 6.3),
        (6.35, 4.85),
        (5.5, 3.65),
        (4.3, 3.1),
        (2.9, 3.2),
        (1.7, 3.95),
        (1., 5.2),
        (0.85, 6.7),
        (1.15, 8.25),
        (2., 9.45),
        (3.25, 10.),
        (4.85, 9.98),
        (6.25, 9.25),
    ]],
};
const WORDMARK: [Glyph; 9] = [
    Glyph {
        advance: 9.,
        strokes: &[BOWL, &[(4.1, 5.2), (7.2, 10.)]],
    }, // R
    Glyph {
        advance: 8.2,
        strokes: &[
            &[
                (1., 3.25),
                (1., 7.6),
                (1.35, 8.95),
                (2.2, 9.75),
                (3.4, 10.),
                (4.65, 9.8),
                (5.8, 9.),
                (6.55, 7.6),
            ],
            &[(6.55, 3.25), (6.55, 10.)],
        ],
    }, // u
    Glyph {
        advance: 8.2,
        strokes: &[
            &[(1., 10.), (1., 3.25)],
            &[
                (1., 5.5),
                (1.7, 4.2),
                (2.8, 3.35),
                (4.1, 3.15),
                (5.35, 3.45),
                (6.25, 4.3),
                (6.6, 5.6),
                (6.6, 10.),
            ],
        ],
    }, // n
    E,
    Glyph {
        advance: 8.7,
        strokes: &[BOWL],
    }, // P
    Glyph {
        advance: 8.3,
        strokes: &[
            &[
                (6.65, 5.55),
                (6.05, 4.25),
                (4.95, 3.4),
                (3.65, 3.15),
                (2.35, 3.5),
                (1.4, 4.45),
                (0.95, 5.75),
                (0.95, 7.5),
                (1.4, 8.8),
                (2.35, 9.7),
                (3.65, 10.),
                (4.95, 9.75),
                (6.05, 8.9),
                (6.65, 7.65),
            ],
            &[(6.65, 3.25), (6.65, 10.)],
        ],
    }, // a
    Glyph {
        advance: 8.5,
        strokes: &[
            &[(1., 3.25), (1., 13.)],
            &[
                (1., 5.55),
                (1.65, 4.25),
                (2.75, 3.4),
                (4.05, 3.15),
                (5.35, 3.5),
                (6.35, 4.45),
                (6.8, 5.75),
                (6.8, 7.5),
                (6.35, 8.8),
                (5.35, 9.7),
                (4.05, 10.),
                (2.75, 9.75),
                (1.65, 8.9),
                (1., 7.65),
            ],
        ],
    }, // p
    E,
    Glyph {
        advance: 6.,
        strokes: &[
            &[(1., 10.), (1., 3.25)],
            &[(1., 5.75), (1.8, 4.3), (2.9, 3.45), (4.1, 3.15), (5., 3.35)],
        ],
    }, // r
];

#[cfg(test)]
mod tests {
    use super::*;

    const PRESETS: [(usize, usize); 4] = [(1920, 1080), (1080, 1920), (2560, 1440), (3440, 1440)];

    fn solid(width: usize, height: usize, shade: u8) -> Vec<u8> {
        [shade, shade, shade, 255].repeat(width * height)
    }

    #[test]
    fn four_presets_keep_the_pill_inside_the_safe_margin_and_touch_nothing_else() {
        for (width, height) in PRESETS {
            let mut mark = Watermark::new(width, height);
            let short = width.min(height);
            assert_eq!(width - mark.x - mark.width, height - mark.y - mark.height);
            assert!((short / 50..short / 40).contains(&(width - mark.x - mark.width)));
            assert!((short / 20..short / 16).contains(&mark.height));
            assert!((short / 6..short / 4).contains(&mark.width));
            let mut frame = solid(width, height, 255);
            mark.composite(&mut frame, 0, 30);
            for (y, row) in frame.chunks_exact(width * 4).enumerate() {
                if (mark.y..mark.y + mark.height).contains(&y) {
                    assert!(row[..mark.x * 4].iter().all(|&v| v == 255));
                    assert!(row[(mark.x + mark.width) * 4..].iter().all(|&v| v == 255));
                } else {
                    assert!(row.iter().all(|&v| v == 255));
                }
            }
            let p = |x, y| frame[((mark.y + y) * width + mark.x + x) * 4];
            assert_eq!(p(0, 0), 255, "rounded transparent corner");
            assert!(
                p(mark.width / 2, 0) > p(mark.width / 2, 2),
                "subtle light border"
            );
            assert!(p(mark.width / 2, 2) < 112, "translucent dark fill");
        }
    }

    #[test]
    fn animated_icon_and_stable_antialiased_lettering_on_black_and_white() {
        for (width, height) in PRESETS {
            let mut mark = Watermark::new(width, height);
            for shade in [0, 255] {
                let mut a = solid(width, height, shade);
                let mut b = a.clone();
                mark.composite(&mut a, 0, 30);
                mark.composite(&mut b, 30, 30);
                let mut changed = 0;
                let mut bright = 0;
                let mut antialiased = 0;
                for y in 0..mark.height {
                    for x in 0..mark.width {
                        let i = ((mark.y + y) * width + mark.x + x) * 4;
                        let diff = a[i..i + 3]
                            .iter()
                            .zip(&b[i..i + 3])
                            .map(|(&a, &b)| a.abs_diff(b))
                            .max()
                            .unwrap();
                        assert_eq!(a[i + 3], 255);
                        if (mark.icon_x..mark.icon_x + mark.icon).contains(&x)
                            && (mark.icon_y..mark.icon_y + mark.icon).contains(&y)
                        {
                            changed += usize::from(diff >= 12);
                        } else {
                            assert_eq!(diff, 0, "static pill and lettering must not flicker");
                        }
                        if x > mark.icon_x + mark.icon
                            && (mark.height / 4..mark.height * 3 / 4).contains(&y)
                        {
                            bright += usize::from(a[i] > 225);
                            antialiased += usize::from((135..225).contains(&a[i]));
                        }
                    }
                }
                assert!(
                    changed > mark.icon * mark.icon / 12,
                    "only {changed} icon pixels changed"
                );
                assert!(
                    bright > 250 && antialiased > 100,
                    "text lacks bright strokes or smooth edges: {bright}/{antialiased}"
                );
            }
        }
    }
}
