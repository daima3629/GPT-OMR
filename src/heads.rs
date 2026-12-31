//! Read whole noteheads independently of the external transcriber.
//! All reported positions refer to the layout image, not the high-res decode.
use crate::scan::{Layout, Row};
use serde::Serialize;

#[derive(Serialize, Clone, Copy, Debug)]
pub struct Head {
    pub x: f64,
    pub y: f64,
    /// Diatonic steps above the middle line.
    pub step: i32,
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accidental: Option<i32>,
}

struct Raster<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
}

impl Raster<'_> {
    fn ink(&self, x: f64, y: f64) -> f64 {
        let (i, j) = (x as usize, y as usize);
        if i + 1 >= self.width || j + 1 >= self.height || x < 0. || y < 0. {
            return 0.;
        }
        let at = j * self.width + i;
        let (a, b) = (x.fract(), y.fract());
        let sample = |k: usize| self.data[k] as f64 * (1. - a) + self.data[k + 1] as f64 * a;
        1. - (sample(at) * (1. - b) + sample(at + self.width) * b) / 255.
    }

    // Refine all five lines together. A single ledger line cannot determine
    // a staff's position. Use narrow windows to follow page curl.
    fn track(&self, row: &Row, scale: f64) -> Vec<(f64, f64)> {
        let gap = row.gap * scale;
        let n = self.width.div_ceil(64);
        let mut knots = Vec::with_capacity(n + 1);
        for k in 0..=n {
            let x = (k * 64) as f64;
            let mut y = (row.center(x / scale) + 0.5) * scale - 0.5;
            let mut points = vec![];
            for l in -2..=2 {
                let target = y + gap * l as f64;
                let mut best = (0., target);
                for j in (target - 0.36 * gap).round() as i32..=(target + 0.36 * gap).round() as i32
                {
                    let v = (0..32)
                        .map(|s| self.ink(x + 2. * (s as f64 - 16.), j as f64))
                        .sum::<f64>();
                    if v > best.0 {
                        best = (v, j as f64);
                    }
                }
                if best.0 > 14. {
                    let mut sum = 0.;
                    let mut count = 0.;
                    for j in -2..=2 {
                        let value = (0..32)
                            .map(|s| self.ink(x + 2. * (s as f64 - 16.), best.1 + j as f64))
                            .sum::<f64>();
                        let v = (value - 8.).max(0.);
                        sum += v * (best.1 + j as f64);
                        count += v;
                    }
                    points.push((l as f64, sum / count));
                }
            }
            let mut g = gap;
            if points.len() >= 4 {
                let a = points[0];
                let b = points[points.len() - 1];
                let estimate = (b.1 - a.1) / (b.0 - a.0);
                if (estimate - gap).abs() < gap * 0.1 {
                    g = estimate;
                    y = points.iter().map(|(l, h)| h - l * g).sum::<f64>() / points.len() as f64;
                }
            }
            knots.push((y, g));
        }
        knots
    }

    fn whole(&self, x: f64, y: f64, g: f64) -> f64 {
        let sample = |dx: f64, dy: f64| self.ink(x + dx * g, y + dy * g);
        // Two thick side walls and a slanted, hollow interior. Ignore the
        // center band, where staff and ledger lines can cross the aperture.
        let mut wall = 0.;
        let mut hole = 0.;
        let mut edge = 0.;
        let mut rim = 0.;
        for s in [-1., 1.] {
            for h in [-0.25, -0.16, 0.16, 0.25] {
                wall += sample(s * 0.49, h) + sample(s * 0.56, h);
                hole += sample(h * 0.27 + s * 0.09, h);
                edge += sample(s * 0.86, h);
            }
            rim += sample(0., s * 0.465) + sample(-0.25, s * 0.445) + sample(0.25, s * 0.445);
        }
        let dark = wall / 16.;
        let white = 1. - hole / 8.;
        if dark < 0.67 || white < 0.52 {
            return 0.;
        }
        0.40 * dark + 0.28 * white + 0.15 * (1. - edge / 8.) + 0.17 * rim / 6.
    }

    // Match the stem, aperture and stroke ends separately. Staff lines at
    // multiples of half a space carry little information about an accidental.
    fn accidental(&self, x: f64, y: f64, gap: f64) -> Option<i32> {
        let mut best = (0.86, None);
        for offset in (1.38 * gap) as usize..=(4.2 * gap) as usize {
            for dy in [-0.07, 0., 0.07] {
                let ink =
                    |u: f64, v: f64| self.ink(x - offset as f64 + u * gap, y + (v + dy) * gap);
                let column = |u, v: f64| {
                    [-0.24, -0.13, 0.13, 0.24]
                        .iter()
                        .map(|t| ink(u, v + t))
                        .sum::<f64>()
                        / 4.
                };
                let left = (column(0., 0.) + ink(0., -0.75) + ink(0., -1.1)) * 0.333333;
                if left < 0.74 {
                    continue;
                }
                let mut consider = |score: f64, alt| {
                    let score = score - 0.012 * (offset as f64 / gap - 2.).max(0.);
                    if score > best.0 {
                        best = (score, Some(alt));
                    }
                };
                let bowl = (ink(0.53, -0.24)
                    + ink(0.50, -0.11)
                    + ink(0.44, 0.11)
                    + ink(0.35, 0.26)
                    + ink(0.22, 0.38)
                    + ink(0.12, 0.5))
                    / 6.;
                let clear = 1.
                    - (ink(0., 0.81)
                        + ink(0.25, -0.26)
                        + ink(0.18, 0.11)
                        + ink(0.49, -0.76)
                        + ink(0.55, 0.3))
                        / 5.;
                consider(0.3 * left + 0.4 * bowl + 0.30 * clear, -1);
                for w in [0.43, 0.46, 0.49, 0.52, 0.55, 0.58, 0.61] {
                    let right = (column(w, 0.) + ink(w, 0.75) + ink(w, 1.1)) / 3.;
                    if right < 0.7 {
                        continue;
                    }
                    let center = 1. - (ink(w / 2., -0.19) + ink(w / 2., 0.19)) / 2.;
                    let bars = [-0.5, 0.5]
                        .iter()
                        .map(|v| ink(w * 0.3, v + 0.11) + ink(w * 0.7, v - 0.11))
                        .sum::<f64>()
                        / 4.;
                    let tails =
                        (ink(w, -0.83) + ink(w, -1.12) + ink(0., 0.83) + ink(0., 1.12)) / 4.;
                    let core = 0.22 * (left + right) + 0.17 * center + 0.16 * bars;
                    consider(core + 0.23 * tails, 1);
                    consider(core + 0.23 * (1. - tails), 0);
                }
            }
        }
        best.1
    }

    // Detect the extensions of a G clef above AND below the five lines.
    // Absence of evidence is not evidence of a bass clef.
    fn treble(&self, row: &Row, scale: f64) -> bool {
        let g = row.gap * scale;
        for x in (self.width / 25..self.width / 3).step_by(2) {
            let x = x as f64;
            let y = row.center(x / scale) * scale;
            let at = |u: f64, v: f64| self.ink(x + u * g, y + v * g);
            if at(0., -0.5) < 0.5
                || at(0., 0.5) < 0.5
                || (-18..=18)
                    .filter(|&v| at(0., f64::from(v) * 0.1) > 0.5)
                    .count()
                    < 34
            {
                continue;
            }
            // Reject the bracket and the instrument-name column.
            let lines = (-2..=2)
                .filter(|&v| {
                    (-3..=3).any(|j| {
                        (1..=15)
                            .filter(|&i| {
                                at(f64::from(i) * 0.22, f64::from(v) + f64::from(j) * 0.06) > 0.45
                            })
                            .count()
                            > 11
                    })
                })
                .count();
            if lines < 4 {
                continue;
            }
            return [-1., 1.].into_iter().all(|side| {
                (0..8)
                    .filter(|&j| {
                        let dy = side * (2.64 + 0.09 * f64::from(j));
                        let count = (3..=33)
                            .filter(|&i| at(f64::from(i) * 0.1, dy) > 0.5)
                            .count();
                        (3..=13).contains(&count)
                    })
                    .count()
                    >= 6
            });
        }
        false
    }

    fn heads(&self, row: &Row, scale: f64) -> Vec<Head> {
        let track = self.track(row, scale);
        let mut matches = vec![];
        let border = (row.gap * scale) as usize;
        for x in (border..self.width.saturating_sub(border)).step_by(2) {
            let fraction = (x % 64) as f64 / 64.;
            let (y0, g0) = track[x / 64];
            let (y1, g1) = track[x / 64 + 1];
            let mid = y0 + (y1 - y0) * fraction;
            let gap = g0 + (g1 - g0) * fraction;
            for step in -12..=12 {
                let y = mid - 0.5 * step as f64 * gap;
                if y < gap || y + gap >= self.height as f64 {
                    continue;
                }
                let x = x as f64;
                if self.ink(x - gap * 0.5, y - gap * 0.18) < 0.4
                    || self.ink(x + gap * 0.5, y + gap * 0.18) < 0.4
                {
                    continue;
                }
                if self.ink(x, y - gap * 0.21) + self.ink(x, y + gap * 0.21) > 0.93 {
                    continue;
                }
                let mut best = (0., x, y);
                for dx in [-1., 0., 1.] {
                    for dy in [-0.08, 0., 0.08] {
                        let score = self.whole(x + dx, y + dy * gap, gap);
                        if score > best.0 {
                            best = (score, x + dx, y + dy * gap);
                        }
                    }
                }
                if best.0 > 0.925 {
                    matches.push(Head {
                        step,
                        x: best.1 / scale,
                        y: best.2 / scale,
                        score: best.0,
                        accidental: None,
                    });
                }
            }
        }
        matches.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut result = Vec::<Head>::new();
        for mut c in matches {
            if !result.iter().any(|other| {
                (other.y - c.y).abs() < row.gap * 0.6 && (other.x - c.x).abs() < row.gap
            }) {
                c.accidental = self.accidental(c.x * scale, c.y * scale, row.gap * scale);
                result.push(c)
            }
        }
        result.sort_by(|a, b| a.x.total_cmp(&b.x));
        result
    }
}

impl Row {
    fn center(&self, x: f64) -> f64 {
        let i = self.centers.partition_point(|p| p.0 < x);
        if i == 0 {
            return self.centers[0].1;
        }
        let a = self.centers[i - 1];
        if i == self.centers.len() {
            return a.1;
        }
        let b = self.centers[i];
        a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0)
    }
}
pub fn detect(layout: &mut Layout, data: &[u8], width: usize) {
    let raster = Raster {
        width,
        height: data.len() / width,
        data,
    };
    let scale = width as f64 / layout.width as f64;
    for row in &mut layout.staves {
        row.treble_clef = raster.treble(row, scale);
        row.whole_heads = raster.heads(row, scale);
    }
    let found: Vec<_> = layout
        .staves
        .iter()
        .flat_map(|r| r.whole_heads.iter().copied())
        .collect();
    for r in &mut layout.staves {
        r.whole_heads.retain(|c| {
            !found.iter().any(|other| {
                other.step.abs() < c.step.abs()
                    && (other.x - c.x).abs() < 0.5 * r.gap
                    && (other.y - c.y).abs() < 0.4 * r.gap
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn open_head_not_filled_or_staff_lines() {
        for filled in [false, true] {
            let mut data = vec![255; 10000];
            for y in 0..100 {
                for x in 0..100 {
                    let (u, v) = ((x as f64 - 50.) / 20., (y as f64 - 50.) / 20.);
                    let outside = (u / 0.79).powi(2) + (v / 0.51).powi(2);
                    let inside = ((u - v * 0.27) / 0.30).powi(2) + (v / 0.39).powi(2);
                    if (outside <= 1. && (filled || inside > 1.)) || (y + 10) % 20 == 0 {
                        data[y * 100 + x] = 0;
                    }
                }
            }
            let r = Raster {
                width: 100,
                height: 100,
                data: &data,
            };
            assert_eq!(r.whole(50., 50., 20.) > 0.925, !filled);
            assert_eq!(r.accidental(50., 50., 20.), None);
        }
    }
}
