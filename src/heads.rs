//! Read noteheads, stems, rests and signatures directly from the scan.
//! All reported positions refer to the layout image, not the high-res decode.
use crate::scan::{Layout, Row};
use serde::Serialize;

#[derive(Serialize, Clone, Copy, Debug)]
pub struct Head {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub diamond: bool,
    #[serde(skip)]
    pub whole_dot: bool,
    pub x: f64,
    pub y: f64,
    /// Diatonic steps above the middle line.
    pub step: i32,
    pub score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accidental: Option<i32>,
}

#[derive(Serialize, Clone, Copy, Debug)]
pub struct Stemmed {
    #[serde(flatten)]
    pub head: Head,
    pub open: bool,
    pub up: bool,
    pub both_stems: bool,
    pub displaced: bool,
    pub dotted: bool,
    pub stem_height: f64,
    pub beams: u32,
    #[serde(skip)]
    pub joins_next: bool,
}
#[derive(Serialize, Clone, Copy, Debug)]
pub struct Rest {
    pub x: f64,
    pub duration: u32,
    pub dotted: bool,
    pub score: f64,
}

#[derive(Serialize, Clone, Copy, Debug)]
pub struct Cross {
    pub x: f64,
    pub step: i32,
    pub circle: bool,
    pub dot: bool,
}
struct Raster<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
}

impl Raster<'_> {
    // Fit a short arc between two heads at the same staff position. Ignore
    // samples on staff lines, and reward a thin stroke with clear margins.
    fn tie_score(&self, a: Head, b: Head, gap: f64, scale: f64) -> f64 {
        let width = (b.x - a.x) / gap;
        if a.step != b.step || !(2.1..=48.).contains(&width) {
            return 0.;
        }
        let g = gap * scale;
        let mut best = 0_f64;
        for sign in [-1., 1.] {
            for depth in [0.28, 0.42, 0.58, 0.77, 0.98, 1.2, 1.45, 1.72] {
                if depth > width * 0.24 + 0.15 || depth < width.min(18.) * 0.035 {
                    continue;
                }
                for offset in [0.56, 0.68, 0.8, 0.92, 1.04, 1.16, 1.28] {
                    let mut total = 0.;
                    let mut count = 0;
                    let mut sides = [0; 3];
                    for j in 1..=25 {
                        let t = j as f64 / 26.;
                        let h = sign * (offset + depth * 4. * t * (1. - t));
                        let level = h - a.step as f64 * 0.5;
                        if level.abs() < 2.25 && (level - level.round()).abs() < 0.16 {
                            continue;
                        }
                        let x = (a.x + (b.x - a.x) * t) * scale;
                        let y = (a.y + (b.y - a.y) * t) * scale + h * g;
                        let s = |v: f64| self.ink(x, y + v * g);
                        let ink = s(0.).max(s(-0.085)).max(s(0.085));
                        let contrast = ink - 0.22 * (s(0.25) + s(-0.25));
                        total += contrast;
                        count += 1;
                        if contrast > 0.38 {
                            sides[(j - 1) / 9] += 1;
                        }
                    }
                    if count >= 10 && sides.iter().all(|&v| v >= 2) {
                        best = best.max(total / count as f64);
                    }
                }
            }
        }
        best
    }
    // A hollow diamond has two thin and two thick diagonals. Probe the
    // corners, the tilted aperture, and white space beyond its sloping sides.
    fn diamonds(&self, row: &Row, scale: f64) -> Vec<Stemmed> {
        let track = &row.grid;
        let mut hits = vec![];
        for x in (0..self.width).step_by(2) {
            let (a, b) = track[x / 64];
            let (c, d) = track[x / 64 + 1];
            let f = (x % 64) as f64 / 64.;
            let g = b + (d - b) * f;
            let mid = a + (c - a) * f;
            let x = x as f64;
            for step in -9..=9 {
                let y = mid - step as f64 * 0.5 * g;
                if self.ink(x - 0.3 * g, y + 0.22 * g) < 0.5
                    || self.ink(x + 0.3 * g, y - 0.22 * g) < 0.5
                {
                    continue;
                }
                if self.ink(x - 0.13 * g, y - 0.17 * g) + self.ink(x + 0.13 * g, y + 0.17 * g) > 1.2
                {
                    continue;
                }
                let mut best = (0., x, y);
                for dx in [-1., 0., 1.] {
                    for dy in [-0.08, 0., 0.08] {
                        let pixel = |u: f64, v: f64| self.ink(x + dx + g * u, y + g * (v + dy));
                        let mut score = 0.;
                        for sign in [-1., 1.] {
                            let s = |u: f64, v: f64| pixel(u * sign, v * sign);
                            score += s(-0.34, 0.22)
                                + s(-0.23, 0.32)
                                + s(-0.42, 0.16)
                                + s(0., 0.55)
                                + s(0.34, 0.25)
                                + s(0.46, 0.15);
                            score +=
                                4. - s(0.18, 0.17) - s(0.12, 0.22) - s(-0.51, 0.36) - s(0.52, 0.34);
                        }
                        if score > best.0 {
                            best = (score, x + dx, y + dy * g);
                        }
                    }
                }
                let (score, x, y) = best;
                if score < 17.0 {
                    continue;
                }
                let Some((up, h)) = self.stem(x, y, g, false, None) else {
                    continue;
                };
                hits.push(Stemmed {
                    head: Head {
                        diamond: true,
                        whole_dot: false,
                        x: x / scale,
                        y: y / scale,
                        score: score / 20.,
                        step,
                        accidental: self.accidental(x, y, g),
                    },
                    up,
                    stem_height: h,
                    open: false,
                    displaced: false,
                    both_stems: false,
                    beams: self.beams(x, y, g, up, h),
                    joins_next: false,
                    dotted: false,
                });
            }
        }
        hits.sort_by(|a, b| b.head.score.total_cmp(&a.head.score));
        let mut out: Vec<Stemmed> = vec![];
        for hit in hits {
            if !out.iter().any(|n| (n.head.x - hit.head.x).abs() < row.gap) {
                out.push(hit);
            }
        }
        out.sort_by(|a, b| a.head.x.total_cmp(&b.head.x));
        out
    }
    // A spoken note has a central downward stem and four diagonal
    // strokes. Sample outside the horizontal staff/ledger line.
    fn crosses(&self, row: &Row, scale: f64) -> Vec<Cross> {
        let track = &row.grid;
        let mut hits: Vec<(Cross, f64)> = vec![];
        for x in 0..self.width {
            let f = (x % 64) as f64 / 64.;
            let (a, b) = track[x / 64];
            let (c, d) = track[x / 64 + 1];
            let g = b + (d - b) * f;
            let mid = a + (c - a) * f;
            let x = x as f64;
            for step in -2..=8 {
                let y = mid - step as f64 * 0.5 * g;
                if self.ink(x, y + 1.25 * g) < 0.36 || self.ink(x, y + 1.75 * g) < 0.36 {
                    continue;
                }
                let mut best = 0_f64;
                let mut cy = y;
                for dy in [-0.12, -0.06, 0., 0.06, 0.12] {
                    let s = |u: f64, v: f64| self.ink(x + u * g, y + (dy + v) * g);
                    let mut diag = 0.;
                    let mut clear = 0.;
                    for sign in [-1., 1.] {
                        for h in [-0.34, -0.24, 0.24, 0.34] {
                            diag += s(sign * h * 0.75, h);
                            clear += s(sign * 0.48, h);
                        }
                    }
                    let score = diag / 8. - clear / 16. - s(0., -0.3) * 0.25;
                    if score > best {
                        best = score;
                        cy = y + dy * g;
                    }
                }
                if best < 0.46 {
                    continue;
                }
                let rim = [-1., 1.]
                    .into_iter()
                    .map(|s| {
                        [0.57, 0.64, 0.71, 0.78]
                            .into_iter()
                            .map(|r| {
                                self.ink(x + s * r * g, cy - 0.23 * g)
                                    + self.ink(x + s * r * g, cy + 0.23 * g)
                            })
                            .fold(0_f64, f64::max)
                    })
                    .sum::<f64>();
                let cross = Cross {
                    x: x / scale,
                    step,
                    circle: rim > 1.65,
                    dot: self.dot(x, cy, g, step),
                };
                if let Some(prev) = hits
                    .iter_mut()
                    .rev()
                    .take(10)
                    .find(|(p, _)| p.step == step && cross.x - p.x < row.gap)
                {
                    if best > prev.1 {
                        *prev = (cross, best);
                    }
                } else {
                    hits.push((cross, best));
                }
            }
        }
        hits.into_iter()
            .map(|p| p.0)
            .filter(|c| {
                self.ink(
                    c.x * scale,
                    (row.center(c.x) - row.gap * (c.step as f64 * 0.5 + 0.85)) * scale,
                ) < 0.5
            })
            .collect()
    }
    // Confirm the stacked digits across at least three vocal staves. A
    // hollow lower lobe of an 8 can otherwise be mistaken for a whole note.
    fn meter_symbol(
        &self,
        rows: &[Row],
        scale: f64,
        left: usize,
        right: usize,
    ) -> Option<((u32, u32), f64)> {
        let g = rows[0].gap * scale;
        let min = if left == 0 {
            self.width / 16
        } else {
            (left as f64 * scale + g) as usize
        };
        let max = (right as f64 * scale) as usize;
        let max = max.min(if left == 0 {
            self.width / 3
        } else {
            min + (g * 13.) as usize
        });
        let mut found = vec![];
        for row in rows.iter().take(4) {
            let mut hits = vec![];
            for col in min..max {
                let x = col as f64;
                let mid = (row.center(x / scale) + 0.5) * scale - 0.5;
                let g = row.gap * scale;
                for shift in [-0.1, 0., 0.1] {
                    let ink = |u: f64, v: f64| {
                        (self.ink(x + g * u, mid + g * (v + shift)) * 1.32).min(1.)
                    };
                    if ink(0.33, 1.48).max(ink(0.55, 1.48)) < 0.48 {
                        continue;
                    }
                    let score = |points: &[(f64, f64)]| {
                        points.iter().map(|&(u, v)| ink(u, v)).sum::<f64>() / points.len() as f64
                    };
                    // The 1 of a two-digit numerator has a long vertical
                    // stroke left of center. Distinguish it from the 6.
                    if ink(-0.43, 1.52) > 0.5
                        && score(&[
                            (-0.75, -1.65),
                            (-0.75, -1.3),
                            (-0.75, -0.75),
                            (-0.75, -0.34),
                            (0.25, -1.46),
                            (1.08, -1.54),
                            (0.2, -0.46),
                            (0.72, -0.28),
                            (-0.43, 0.5),
                            (0.54, 0.5),
                        ]) > 0.79
                        && score(&[
                            (-0.2, -1.6),
                            (-0.2, -1.25),
                            (-0.2, -0.67),
                            (0.02, 1.55),
                            (0., 0.51),
                        ]) < 0.23
                    {
                        hits.push(((12, 8), x));
                        break;
                    }
                    if ink(-0.43, 1.52) > 0.6
                        && score(&[
                            (-0.35, 2.48),
                            (0., 2.48),
                            (0.35, 2.48),
                            (-0.35, -2.48),
                            (0., -2.48),
                            (0.35, -2.48),
                        ]) < 0.16
                        && score(&[
                            (-0.42, -1.39),
                            (0.39, -1.39),
                            (-0.42, -0.5),
                            (0.46, -0.49),
                            (-0.45, 0.55),
                            (0.51, 0.57),
                            (-0.34, 0.72),
                            (-0.45, 1.68),
                            (0.45, 1.65),
                        ]) > 0.8
                        && score(&[(0., 1.62), (0., 1.46), (0., 0.52), (0., -0.49), (0., -1.45)])
                            < 0.19
                    {
                        let top = if score(&[(-0.18, -1.76), (0.05, -1.78), (0.22, -1.8)]) > 0.7
                            && ink(0.42, -1.44) < 0.45
                        {
                            5
                        } else if score(&[(-0.44, -0.78), (-0.53, -0.7), (-0.55, -0.82)]) < 0.45
                            && score(&[(0.49, -1.21), (0.5, -1.38), (0.33, -0.72)]) > 0.67
                        {
                            9
                        } else {
                            6
                        };
                        hits.push(((top, 8), x));
                        break;
                    }
                    let four = |cy: f64| {
                        let at = |u, v| ink(u, v + cy);
                        at(0.27, 0.62)
                            + at(0.27, 0.32)
                            + at(0.27, -0.2)
                            + at(0.27, -0.45)
                            + at(-0.05, -0.75)
                            + at(-0.2, -0.35)
                            + at(-0.43, 0.12)
                            + at(-0.08, 0.46)
                            - at(-0.1, 0.19)
                            - at(-0.42, 0.66)
                            - at(0.48, -0.68)
                    };
                    if four(-1.) > 5.65 && four(1.) > 5.65 {
                        hits.push(((4, 4), x));
                        break;
                    }
                    if four(1.) > 5.65
                        && score(&[
                            (-0.42, -1.59),
                            (0.42, -1.59),
                            (-0.45, -0.49),
                            (0.43, -0.48),
                            (0.36, -1.33),
                            (0.38, -0.68),
                        ]) > 0.78
                        && score(&[(0., -1.52), (0., -0.52), (-0.38, -1.24), (-0.4, -0.78)]) < 0.25
                    {
                        hits.push(((3, 4), x));
                        break;
                    }
                }
            }
            found.push(hits);
        }
        for &(m, x) in found.iter().flatten() {
            if found
                .iter()
                .filter(|hits| {
                    hits.iter()
                        .any(|&(v, u)| m == v && (x - u).abs() < g * 0.45)
                })
                .count()
                >= if left == 0 && m == (6, 8) { 4 } else { 3 }
            {
                return Some((m, x / scale));
            }
        }
        None
    }
    // Test aligned key signatures on the first four staves of a regular
    // SATB system. Require a sequence of symbols in the conventional order.
    fn signature(&self, rows: &[Row], scale: f64, left: usize, right: usize) -> Option<i32> {
        let gap = rows[0].gap * scale;
        let begin = if left == 0 {
            self.width / 20
        } else {
            (left as f64 * scale + 0.5 * gap) as usize
        };
        let until = if left == 0 {
            self.width / 3
        } else {
            begin + (9. * gap) as usize
        };
        let end = (right as f64 * scale) as usize;
        let mut best = None;
        let mut length = usize::from(left != 0);
        let mut canceled_at = 0;
        let mut last_sign = 0;
        let mut partial = None;
        for direction in [-1i32, 1, -2, 2, -3, 3, -4, 4, -5, 5, -6, 6] {
            let natural = direction.abs() >= 2;
            let skip = direction.unsigned_abs().saturating_sub(2) as usize;
            if natural && left == 0 {
                continue;
            }
            let order = if direction < 0 {
                [0, 3, -1, 2, -2, 1, -3]
            } else {
                [4, 1, 5, 2, -1, 3, 0]
            };
            // Cancellation naturals can resemble the first flat. Keep every
            // viable prefix until the spacing of the next sign resolves it.
            let mut marks: Vec<usize> = vec![];
            for (j, &step) in order.iter().skip(skip).enumerate() {
                let mut votes = vec![];
                let (lo, hi) = if j == 0 {
                    (begin, until.min(end))
                } else {
                    (
                        marks[0] + (0.74 * gap) as usize,
                        (marks.last()? + (1.6 * gap) as usize).min(end),
                    )
                };
                for (staff, row) in rows.iter().take(4).enumerate() {
                    let g = row.gap * scale;
                    let bass = staff == 3 || (matches!(rows.len(), 2 | 4) && staff == 1);
                    let level = step - if bass { 2 } else { 0 };
                    let mut hits = vec![];
                    for col in lo..hi {
                        let x = col as f64;
                        let mid = (row.center(x / scale) + 0.5) * scale - 0.5;
                        let center = mid - f64::from(level) * g * 0.5;
                        if self.ink(x, center - 0.73 * g) < 0.3 {
                            continue;
                        }
                        for dy in [0., -0.09, 0.09, -0.18, 0.18] {
                            let ink = |u: f64, v: f64| {
                                (self.ink(x + u * g, center + (v + dy) * g) * 1.4).min(1.)
                            };
                            let column = |u| {
                                [-1.08, -0.8, -0.62, -0.3, -0.14, 0.21, 0.37]
                                    .iter()
                                    .map(|&v| ink(u, v))
                                    .sum::<f64>()
                                    / 7.
                            };
                            if column(0.) < if natural { 0.66 } else { 0.78 } {
                                continue;
                            }
                            let ok = if natural {
                                ink(0., 0.81) + ink(0., 1.22) < 0.9
                                    && ink(0.23, -0.5) + ink(0.23, 0.5) > 1.08
                                    && [0.38, 0.43, 0.48, 0.53, 0.58].into_iter().any(|u| {
                                        ink(u, -0.8) + ink(u, -1.22) < 0.9
                                            && ink(u, 0.8)
                                                + ink(u, 0.22)
                                                + ink(u, -0.21)
                                                + ink(u, 1.18)
                                                > 2.6
                                    })
                            } else if direction < 0 {
                                ink(0., 0.8) < 0.5
                                    && ink(0.22, -0.16) < 0.6
                                    && ink(0.47, -0.23)
                                        + ink(0.45, 0.03)
                                        + ink(0.31, 0.24)
                                        + ink(0.21, 0.37)
                                        + ink(0.27, -0.5)
                                        > 3.28
                            } else {
                                ink(0., 0.87) > 0.55
                                    && ink(0.23, -0.16) < 0.64
                                    && ink(0.23, 0.16) < 0.64
                                    && ink(0.23, -0.5) + ink(0.23, 0.5) > 1.48
                                    && [0.39, 0.44, 0.49, 0.54]
                                        .into_iter()
                                        .any(|u| column(u) > 0.7 && ink(u, 0.8) > 0.53)
                            };
                            if ok {
                                hits.push(col);
                                break;
                            }
                        }
                    }
                    votes.push(hits);
                }
                let mut next = vec![];
                for &v in votes.iter().flatten() {
                    if j != 0
                        && !marks.iter().any(|&from| {
                            let delta = v.saturating_sub(from);
                            ((0.74 * gap) as usize..(1.6 * gap) as usize).contains(&delta)
                        })
                    {
                        continue;
                    }
                    let n = votes
                        .iter()
                        .filter(|z| z.iter().any(|x| (x.abs_diff(v) as f64) < gap * 0.42))
                        .count();
                    if n >= if j == 0 && !natural && rows.len() > 2 {
                        3
                    } else {
                        2
                    } {
                        next.push(v);
                    }
                }
                if next.is_empty() {
                    break;
                }
                next.sort_unstable();
                next.dedup();
                marks = next;
                if natural {
                    if skip > 0 && j >= 2 && marks[0] < begin + (5.5 * gap) as usize {
                        partial.get_or_insert(direction.signum() * skip as i32);
                    }
                    if skip == 0 && j >= 1 {
                        canceled_at = canceled_at.max(*marks.last()?);
                    }
                } else if j + 1 > length {
                    length = j + 1;
                    best = Some(direction * length as i32);
                    last_sign = *marks.last()?;
                }
            }
        }
        if canceled_at > 0 && last_sign <= canceled_at + (gap * 0.65) as usize {
            Some(0)
        } else {
            best.or(partial)
        }
    }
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
            // A curved scan can move the line outside the search band,
            // or a dense chord can bias one of the five peaks. Fit all
            // five lines in a shorter window when the first fit is weak.
            let residual = points
                .iter()
                .map(|&(l, h)| (h - y - l * g).abs())
                .fold(0., f64::max);
            if (points.len() < 4 || residual > 0.12 * gap)
                && let Some((center, spacing)) = self.local_grid(x, y, gap)
            {
                y = center;
                g = spacing;
            }
            knots.push((y, g));
        }
        // A missed peak can shift a whole window by a line. Recheck
        // discontinuities against the neighboring windows before sampling
        // heads, keeping the original grid if the image is ambiguous.
        let original = knots.clone();
        for k in 1..n {
            let center = (original[k - 1].0 + original[k + 1].0) * 0.5;
            if (center - original[k].0).abs() > 0.24 * gap
                && let Some((mid, spacing)) = self.local_grid((k * 64) as f64, center, gap)
                && (mid - center).abs() < (original[k].0 - center).abs()
            {
                knots[k] = (mid, spacing);
            }
        }
        knots
    }

    fn local_grid(&self, x: f64, center: f64, gap: f64) -> Option<(f64, f64)> {
        let radius = (gap * 0.9).ceil() as i32;
        let mut best = (0., center);
        let line = |y: f64| (-12..=12).map(|dx| self.ink(x + dx as f64, y)).sum::<f64>();
        for dy in -radius..=radius {
            let y = center + dy as f64;
            let strength = (-2..=2)
                .map(|l| line(y + l as f64 * gap).min(18.))
                .sum::<f64>();
            if strength > best.0 {
                best = (strength, y);
            }
        }
        if best.0 < 49. {
            return None;
        }
        let mut samples = Vec::new();
        for l in -2..=2 {
            let expected = best.1 + l as f64 * gap;
            let (mut weight, mut sum) = (0., 0.);
            for dy in -2..=2 {
                let y = expected + dy as f64;
                let ink = (line(y) - 7.).max(0.);
                weight += ink;
                sum += y * ink;
            }
            if weight > 6. {
                samples.push((l as f64, sum / weight));
            }
        }
        if samples.len() < 4 {
            return None;
        }
        let count = samples.len() as f64;
        let mean = samples.iter().map(|p| p.0).sum::<f64>() / count;
        let spacing = samples.iter().map(|&(l, y)| (l - mean) * y).sum::<f64>()
            / samples
                .iter()
                .map(|&(l, _)| (l - mean).powi(2))
                .sum::<f64>();
        let mid = samples.iter().map(|&(l, y)| y - l * spacing).sum::<f64>() / count;
        ((spacing - gap).abs() < 0.1 * gap
            && samples
                .iter()
                .all(|&(l, y)| (mid + l * spacing - y).abs() < 0.14 * gap))
        .then_some((mid, spacing))
    }

    fn whole(&self, x: f64, y: f64, g: f64) -> f64 {
        let raw = self.whole_score(x, y, g, 1.);
        if raw > 0.925 {
            raw
        } else {
            raw.max(self.whole_score(x, y, g, 1.28) - 0.05)
        }
    }
    fn wide_whole(&self, x: f64, y: f64, g: f64) -> f64 {
        let sample = |a: f64, b: f64| (self.ink(x + a * g, y + b * g) * 1.22).min(1.);
        let mut score = 0.;
        for s in [-1., 1.] {
            for h in [-0.27, -0.19, 0.19, 0.27] {
                score += sample(s * 0.62, h) + sample(s * 0.70, h) + 1.
                    - sample(s * 0.13 + h * 0.28, h)
                    + 1.
                    - sample(s * 1.05, h);
            }
            score += sample(0., s * 0.51) + sample(s * 0.3, s * 0.48);
        }
        score / 36.
    }
    fn whole_score(&self, x: f64, y: f64, g: f64, contrast: f64) -> f64 {
        let sample = |dx: f64, dy: f64| (contrast * self.ink(x + dx * g, y + dy * g)).min(1.);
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
    // A double sharp has four solid corners, a narrow waist and no
    // vertical stroke through the middle. Ignore staff lines at y=0.
    fn double_sharp(&self, x: f64, y: f64, g: f64) -> bool {
        (20..=33).any(|col| {
            let cx = x - g * col as f64 * 0.05;
            [-0.06, 0., 0.06].into_iter().any(|dy| {
                let s = |u: f64, v: f64| self.ink(cx + u * g, y + (v + dy) * g);
                if s(0., -0.3) + s(0., 0.3) > 0.54 || s(0., 0.) < 0.45 {
                    return false;
                }
                [-1., 1.].into_iter().all(|a| {
                    [-1., 1.].into_iter().all(|b| {
                        s(0.27 * a, 0.31 * b) + s(0.36 * a, 0.22 * b) + s(0.21 * a, 0.19 * b) > 2.35
                            && s(0.36 * a, 0.66 * b) < 0.48
                    })
                })
            })
        })
    }

    fn accidental(&self, x: f64, y: f64, gap: f64) -> Option<i32> {
        self.accidental_in(x, y, gap, 4.2, 3.38)
    }

    fn accidental_in(&self, x: f64, y: f64, gap: f64, space: f64, sharp_limit: f64) -> Option<i32> {
        let mut best = (0.86, None);
        for offset in (1.26 * gap) as usize..=(space * gap) as usize {
            for dy in [-0.07, 0., 0.07] {
                let ink = |u: f64, v: f64| {
                    (1.32 * self.ink(x - offset as f64 + u * gap, y + (v + dy) * gap)).min(1.)
                };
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
                if bowl > 0.75
                    && offset as f64 > 1.9 * gap
                    && ink(0., 0.85) < 0.4
                    && [0.61, 0.66, 0.71, 0.76].into_iter().any(|w| {
                        ink(w, -1.12) + ink(w, -0.76) + ink(w, -0.21) + ink(w, 0.24) > 3.55
                            && ink(w + 0.44, -0.14) + ink(w + 0.42, 0.12) + ink(w + 0.26, 0.34)
                                > 2.48
                            && ink(w, 0.85) + ink(w + 0.35, -0.75) < 0.52
                    })
                {
                    return Some(-2);
                }
                let clear = 1.
                    - (ink(0., 0.81)
                        + ink(0.25, -0.26)
                        + ink(0.18, 0.11)
                        + ink(0.49, -0.76)
                        + ink(0.55, 0.3))
                        / 5.;
                consider(0.3 * left + 0.4 * bowl + 0.30 * clear, -1);
                if offset as f64 > gap * sharp_limit {
                    continue;
                }
                for w in [0.37, 0.40, 0.43, 0.46, 0.49, 0.52, 0.55, 0.58, 0.61] {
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
                    // Both extending stems distinguish a natural on a
                    // ledger line from a flat with a thick bowl.
                    if left > 0.84
                        && right > 0.84
                        && tails < 0.2
                        && bars > 0.8
                        && ink(w, 0.84) + ink(w, 1.22) + ink(0., -1.17) > 2.5
                    {
                        consider(0.98, 0);
                    }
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
        for x in self.width / 25..self.width / 3 {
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
                        let dy = side * (2.36 + 0.09 * f64::from(j));
                        let count = (3..=33)
                            .filter(|&i| at(f64::from(i) * 0.1, dy) > 0.5)
                            .count();
                        (3..=13).contains(&count)
                    })
                    .count()
                    >= 5
            });
        }
        false
    }

    // Compare the shape at the beginning of a piano staff with the clefs
    // printed in the same typeface on the soprano and bass staves. Ignore
    // the staff lines and allow a little drift from scanning or page curl.
    fn piano_clef(&self, rows: &[Row], scale: f64, index: usize) -> Option<bool> {
        let g = rows[0].gap * scale;
        let bass = if rows.len() == 4 { 1 } else { 3 };
        let x = (self.width / 25..self.width / 3).find(|&u| {
            [0, bass, index].iter().all(|&k| {
                let r = &rows[k];
                let y = r.center(u as f64 / scale) * scale;
                (-7..=7)
                    .filter(|&i| {
                        (-2..=2)
                            .any(|dx| self.ink(u as f64 + dx as f64, y + i as f64 * g * 0.25) > 0.5)
                    })
                    .count()
                    >= 14
            })
        })? as f64;
        let shape = |k: usize, dx: f64, dy: f64| {
            let r = &rows[k];
            let mid = (r.center(x / scale) + 0.5) * scale - 0.5;
            let mut samples = vec![];
            for j in -23i32..=23 {
                if (j % 8).abs() <= 1 || (j % 8).abs() == 7 {
                    continue;
                }
                for i in 5..=28 {
                    samples.push(
                        self.ink(x + g * (i as f64 / 8. + dx), mid + g * (j as f64 / 8. + dy))
                            > 0.48,
                    );
                }
            }
            samples
        };
        let high = shape(0, 0., 0.);
        let low = shape(bass, 0., 0.);
        let mut matches = [0.; 2];
        for dx in -4..=4 {
            for dy in -1..=1 {
                let notes = shape(index, dx as f64 / 8., dy as f64 / 8.);
                for (i, prototype) in [&high, &low].iter().enumerate() {
                    let mut both = 0;
                    let mut either = 0;
                    for (&a, &b) in prototype.iter().zip(&notes) {
                        both += usize::from(a && b);
                        either += usize::from(a || b);
                    }
                    if either > 60 {
                        matches[i] = f64::max(matches[i], both as f64 / either as f64);
                    }
                }
            }
        }
        (matches[0].max(matches[1]) > 0.48 && (matches[0] - matches[1]).abs() > 0.12)
            .then_some(matches[0] > matches[1])
    }

    // Small change clefs on the piano staves. The F clef has two dots
    // straddling line four. The G clef loops above and below the staff.
    fn changes(&self, row: &Row, scale: f64) -> Vec<(f64, char)> {
        let mut found: Vec<(f64, char)> = vec![];
        let track = &row.grid;
        for i in self.width / 12..self.width {
            let f = (i % 64) as f64 / 64.;
            let (a, b) = track[i / 64];
            let (c, d) = track[i / 64 + 1];
            let g = b + (d - b) * f;
            let y = a + (c - a) * f;
            let x = i as f64;
            if found.last().is_some_and(|p| x - p.0 * scale < g * 2.) {
                continue;
            }
            for v in [-0.08, 0., 0.08] {
                let ink = |u: f64, h: f64| (self.ink(x + u * g, y + (h + v) * g) * 1.28).min(1.);
                let score = |pts: &[(f64, f64)]| {
                    pts.iter().map(|&(u, h)| ink(u, h)).sum::<f64>() / pts.len() as f64
                };
                if ink(0., -1.36) > 0.5
                    && ink(0., -0.63) > 0.5
                    && score(&[
                        (-0.54, -1.24),
                        (-0.49, -0.78),
                        (-0.6, -0.33),
                        (-0.75, 0.14),
                        (-1.42, -0.79),
                        (-1.51, -1.18),
                        (-1.32, -1.17),
                        (-1.16, -1.64),
                    ]) > 0.78
                    && score(&[
                        (0.25, -1.35),
                        (0.23, -0.62),
                        (-0.27, -1.35),
                        (-0.92, -1.3),
                        (-0.95, -0.73),
                        (-1.39, -0.42),
                    ]) < 0.25
                {
                    found.push((x / scale, '?'));
                    break;
                }
                if ink(-0.25, 2.53) > 0.56
                    && ink(0.38, -1.75) > 0.45
                    && score(&[
                        (-0.31, 2.39),
                        (-0.18, 2.67),
                        (0., -1.47),
                        (0.49, -0.82),
                        (0.19, -0.45),
                        (-0.67, 0.34),
                        (-0.73, 0.75),
                        (-0.36, 0.75),
                        (0.12, 0.46),
                        (0.56, 0.67),
                        (0.55, 1.23),
                        (-0.55, 1.36),
                    ]) > 0.77
                    && score(&[
                        (-0.33, -1.4),
                        (0.22, -1.38),
                        (0.13, -0.8),
                        (-0.45, -0.54),
                        (0.49, -0.23),
                        (0.26, 1.15),
                    ]) < 0.31
                {
                    found.push((x / scale, '&'));
                    break;
                }
            }
        }
        found
    }

    fn stem(
        &self,
        x: f64,
        y: f64,
        g: f64,
        reverse: bool,
        direction: Option<bool>,
    ) -> Option<(bool, f64)> {
        let mut best = (0., false, 0.);
        for s in [-1., 1.] {
            if direction.is_some_and(|up| up != (s > 0.)) {
                continue;
            }
            for i in 9..=15 {
                let col = x + g * if reverse { -s } else { s } * f64::from(i) * 0.05;
                let dark = |v: f64| self.ink(col, y - v * s * g);
                if dark(0.7) < 0.4 || dark(1.3) < 0.4 {
                    continue;
                }
                let d = (4..=24).map(|j| dark(f64::from(j) * 0.1)).sum::<f64>() / 21.;
                if d > best.0 && d > 0.62 {
                    let h = (25..=80)
                        .find(|&j| dark(f64::from(j) * 0.1) < 0.32)
                        .or_else(|| (81..=175).find(|&j| dark(f64::from(j) * 0.1) < 0.32))
                        .unwrap_or(80);
                    best = (d, s > 0., f64::from(h) * 0.1);
                }
            }
        }
        (best.0 > 0.).then_some((best.1, best.2))
    }

    fn beams(&self, x: f64, y: f64, g: f64, up: bool, h: f64) -> u32 {
        let sign = if up { 1. } else { -1. };
        let at = |a: f64, v: f64| self.ink(x + (sign * 0.56 + a) * g, y + sign * (v - h) * g);
        let mut max = 0;
        for side in [-1., 1.] {
            let mut count = 0;
            for k in 0..3 {
                let base = f64::from(k) * 0.76;
                let dark = (0..=13)
                    .filter(|&j| {
                        let v = base + f64::from(j) * 0.05;
                        at(side * 0.28, v) + at(side * 0.41, v) > 1.38
                    })
                    .count();
                if dark < 5 {
                    break;
                }
                count += 1;
            }
            max = max.max(count);
        }
        // A single flag curves to the right for both stem directions.
        if max == 0 && h > 2.85 {
            let hits = [
                (0.13, 0.78),
                (0.20, 0.88),
                (0.24, 0.99),
                (0.34, 1.08),
                (0.43, 1.17),
                (0.57, 1.28),
                (0.67, 1.39),
                (0.76, 1.52),
            ]
            .iter()
            .filter(|&&(dx, dy)| at(dx, dy) > 0.42)
            .count();
            if hits >= 6 {
                max = 1;
            }
            let band = |lo: i32, hi: i32| {
                (lo..=hi)
                    .filter(|&j| {
                        let v = f64::from(j) * 0.05;
                        at(0.23, v) + at(0.34, v) + at(0.42, v) > 1.65
                    })
                    .count()
            };
            if band(9, 24) >= 5 {
                max = if band(26, 39) >= 5 { 2 } else { 1 };
            }
        }
        max
    }
    fn slanted(&self, x: f64, y: f64, g: f64, width: f64) -> (bool, f64) {
        let ink = |a: f64, b: f64| self.ink(x + a * g * width, y + b * g);
        let mut inside = 0.;
        let mut outside = 0.;
        let mut center = 0.;
        for s in [-1., 1.] {
            for (u, v) in [
                (0.48, -0.28),
                (0.53, -0.16),
                (0.32, -0.38),
                (0.18, -0.39),
                (-0.09, -0.3),
                (-0.24, -0.19),
            ] {
                inside += ink(s * u, s * v);
            }
            for (u, v) in [
                (0.76, -0.2),
                (0.74, 0.2),
                (0.38, 0.4),
                (0.51, 0.31),
                (-0.66, 0.37),
            ] {
                outside += ink(s * u, s * v);
            }
            for (u, v) in [(0., -0.12), (0.19, -0.17), (0.32, -0.20), (0.12, -0.25)] {
                center += ink(s * u, s * v);
            }
        }
        let open = center < 4.;
        let mid = if open { 1. - center / 8. } else { center / 8. };
        (
            open,
            0.47 * inside / 12. + 0.28 * (1. - outside / 10.) + 0.25 * mid,
        )
    }

    // Many older engraving styles have a much steeper white slash
    // through a half note than modern digital fonts.
    fn steep(&self, x: f64, y: f64, g: f64) -> f64 {
        let ink = |u: f64, v: f64| self.ink(x + u * g, y + v * g);
        let mut dark = 0.;
        let mut white = 0.;
        for s in [-1., 1.] {
            for (a, b) in [
                (-0.44, -0.13),
                (-0.35, -0.21),
                (-0.25, -0.31),
                (-0.13, -0.36),
                (-0.01, -0.4),
                (0.52, -0.21),
            ] {
                dark += ink(s * a, s * b);
            }
            for (a, b) in [
                (0.12, -0.13),
                (0.20, -0.20),
                (0.25, -0.26),
                (0.43, 0.36),
                (0.7, -0.22),
                (0.71, 0.22),
            ] {
                white += 1. - ink(s * a, s * b);
            }
        }
        (dark + white) / 24.
    }

    // Some fonts have a wider oval with a thin rim near the stem.
    fn wide_half(&self, x: f64, y: f64, g: f64) -> f64 {
        let mut score = 0.;
        for s in [-1., 1.] {
            let ink = |a: f64, b: f64| self.ink(x + s * a * g, y + s * b * g);
            for (a, b) in [
                (-0.47, -0.13),
                (-0.36, -0.23),
                (-0.23, -0.31),
                (-0.08, -0.4),
                (0.12, -0.46),
                (0.31, -0.48),
            ] {
                score += ink(a, b);
            }
            for (a, b) in [
                (0.06, -0.17),
                (0.18, -0.21),
                (0.28, -0.24),
                (0.39, -0.21),
                (-0.53, -0.36),
                (-0.78, -0.2),
                (0.82, -0.23),
            ] {
                score += 1. - ink(a, b);
            }
        }
        score / 26.
    }

    fn dot(&self, x: f64, y: f64, g: f64, step: i32) -> bool {
        self.dot_size(x, y, g, step, true)
    }
    fn engraved_dot(&self, n: &Stemmed, gap: f64, scale: f64) -> bool {
        let g = gap * scale;
        let x = n.head.x * scale;
        let y = n.head.y * scale;
        let offset = if n.head.step % 2 == 0 { 0.5 } else { 0. };
        [offset, -offset].into_iter().any(|dy| {
            (9..=17).any(|i| {
                let cx = x + g * i as f64 / 10.;
                let cy = y + dy * g;
                let ink = |a: f64, b: f64| self.ink(cx + a * g, cy + b * g);
                ink(0., 0.) > 0.75
                    && [-1., 1.].into_iter().all(|s| {
                        ink(s * 0.09, 0.) > 0.65
                            && ink(0., s * 0.09) > 0.65
                            && ink(s * 0.36, 0.) < 0.3
                            && ink(0., s * 0.33) < 0.4
                    })
            })
        })
    }
    fn dot_size(&self, x: f64, y: f64, g: f64, step: i32, large: bool) -> bool {
        let cy = if step % 2 == 0 { y - 0.5 * g } else { y };
        [-0.08, 0., 0.08].into_iter().any(|offset| {
            (8..=20).any(|i| {
                let cy = cy + offset * g;
                let cx = x + g * 0.1 * f64::from(i);
                let mut core = 0.;
                let mut surround = 0.;
                for s in [-1., 1.] {
                    core += self.ink(cx + s * g * 0.08, cy) + self.ink(cx, cy + s * g * 0.08);
                    surround += self.ink(cx + s * g * 0.26, cy) + self.ink(cx, cy + s * g * 0.26);
                }
                (core > 2.92 && surround < 0.85)
                    || (large
                        && core > 3.35
                        && i >= 10
                        && [-0.25, 0.25].into_iter().all(|u| {
                            [-0.25, 0.25]
                                .into_iter()
                                .all(|v| self.ink(cx + u * g, cy + v * g) < 0.36)
                        })
                        && [-1., 1.]
                            .into_iter()
                            .map(|s| {
                                self.ink(cx + s * g * 0.35, cy) + self.ink(cx, cy + s * g * 0.35)
                            })
                            .sum::<f64>()
                            < 0.64)
            })
        })
    }
    // The whole rest hangs below the fourth line. Check both sides of
    // the rectangle as well as the white space above and below it.
    fn measure_rests(&self, row: &Row, scale: f64) -> Vec<f64> {
        let track = &row.grid;
        let mut centers = Vec::new();
        for px in 0..self.width {
            let f = (px % 64) as f64 / 64.;
            let (a, b) = track[px / 64];
            let (c, d) = track[px / 64 + 1];
            let g = b + f * (d - b);
            let mid = a + f * (c - a);
            let x = px as f64;
            let ink = |dx: f64, dy: f64| self.ink(x + dx * g, mid + dy * g);
            if ink(0., -0.72) < 0.6 || centers.last().is_some_and(|p: &f64| x - p * scale < g) {
                continue;
            }
            if [-0.45, 0., 0.45].iter().all(|&dx| {
                ink(dx, -0.78) > 0.55
                    && ink(dx, -0.62) > 0.55
                    && ink(dx, -1.3) < 0.25
                    && ink(dx, -0.24) < 0.25
            }) && [-0.83, 0.83]
                .iter()
                .all(|&dx| ink(dx, -0.72) < 0.25 && ink(dx, -0.55) < 0.25)
            {
                centers.push(x / scale);
            }
        }
        centers
    }

    fn rests(&self, row: &Row, scale: f64) -> Vec<Rest> {
        let track = &row.grid;
        let mut candidates = vec![];
        for x in 0..self.width {
            let f = (x % 64) as f64 / 64.;
            let (a, b) = track[x / 64];
            let (c, d) = track[x / 64 + 1];
            let g = b + f * (d - b);
            let mid = a + f * (c - a);
            let x = x as f64;
            let raised = row.stemmed.windows(2).any(|p| {
                p[0].beams > 0
                    && p[1].beams > 0
                    && !p[0].up
                    && !p[1].up
                    && x - p[0].head.x * scale > 1.6 * g
                    && p[1].head.x * scale - x > 1.6 * g
            });
            let lowered = row.stemmed.windows(2).any(|p| {
                p[0].beams > 0
                    && p[1].beams > 0
                    && p[0].up
                    && p[1].up
                    && x - p[0].head.x * scale > 1.6 * g
                    && p[1].head.x * scale - x > 1.6 * g
            });
            let high_quarter =
                self.ink(x, mid - 1.36 * g) > 0.35 && self.ink(x - 0.29 * g, mid - 0.27 * g) > 0.26;
            if !raised
                && !high_quarter
                && !lowered
                && self.ink(x, mid - g * 0.23) < 0.25
                && self.ink(x - g * 0.4, mid - g * 0.48) < 0.25
            {
                continue;
            }
            for v in [
                -0.06_f64, 0., 0.06, -2.06, -2., -1.94, 0.94, 1., 1.06, 1.94, 2., 2.06, -1.06, -1.,
                -0.94,
            ] {
                let quarter_only = (-1.5..-0.5).contains(&v);
                if (v < -1.5 && !raised) || (v > 0.5 && !lowered) || (quarter_only && !high_quarter)
                {
                    continue;
                }
                let y = mid + g * v;
                let ink = |u: f64, h: f64| (1.31 * self.ink(x + u * g, y + h * g)).min(1.);
                let mut test = |duration, dark: &[(f64, f64)], light: &[(f64, f64)]| {
                    let average = |points: &[(f64, f64)]| {
                        points.iter().map(|&(u, h)| ink(u, h)).sum::<f64>() / points.len() as f64
                    };
                    let black = average(dark);
                    if black < 0.78 {
                        return;
                    }
                    let white = 1. - average(light);
                    let score = (black + white) / 2.;
                    if score > 0.885 {
                        candidates.push(Rest {
                            x: x / scale,
                            duration,
                            dotted: self.dot(x, y, g, 0),
                            score,
                        });
                    }
                };
                if !quarter_only && ink(-0.4, -0.47) > 0.45 && ink(0., 0.44) > 0.32 {
                    test(
                        4,
                        &[
                            (-0.4, -0.46),
                            (-0.31, -0.36),
                            (-0.5, -0.45),
                            (-0.4, -0.57),
                            (-0.35, -0.23),
                            (-0.1, -0.25),
                            (0.25, -0.4),
                            (0.31, -0.56),
                            (0.14, -0.14),
                            (0.06, 0.2),
                            (-0.02, 0.51),
                            (-0.1, 0.74),
                        ],
                        &[
                            (0., -0.54),
                            (-0.2, -0.75),
                            (-0.33, 0.26),
                            (0.4, 0.2),
                            (0.3, 0.56),
                            (-0.37, 0.66),
                            (0.57, -0.45),
                            (-0.72, -0.46),
                        ],
                    );
                }
                if v.abs() > 0.5 && !quarter_only {
                    continue;
                }
                if ink(0., -0.36) > 0.5 && ink(-0.29, 0.73) > 0.37 {
                    test(
                        8,
                        &[
                            (0.18, -0.77),
                            (0.28, -0.7),
                            (0.05, -0.55),
                            (0.16, -0.44),
                            (0., -0.32),
                            (-0.12, -0.17),
                            (0., -0.16),
                            (0.04, 0.19),
                            (0.22, 0.54),
                            (0., 0.54),
                            (-0.24, 0.53),
                            (-0.34, 0.68),
                            (-0.24, 0.81),
                            (-0.12, 1.14),
                        ],
                        &[
                            (-0.29, -0.76),
                            (-0.47, -0.24),
                            (0.5, -0.33),
                            (-0.23, 0.21),
                            (0.44, 0.23),
                            (0.05, 0.8),
                            (0.29, 0.83),
                            (-0.58, 0.55),
                            (0.22, 1.17),
                        ],
                    );
                }
                if !quarter_only
                    && ink(0., -0.21) > 0.7
                    && ink(-0.56, -0.22) > 0.5
                    && ink(0.56, -0.22) > 0.5
                {
                    test(
                        16,
                        &[
                            (-0.48, -0.19),
                            (-0.48, -0.34),
                            (0., -0.19),
                            (0., -0.34),
                            (0.48, -0.19),
                            (0.48, -0.34),
                        ],
                        &[
                            (-0.4, 0.21),
                            (0., 0.22),
                            (0.4, 0.21),
                            (-0.4, -0.64),
                            (0., -0.64),
                            (0.4, -0.64),
                            (-0.9, -0.22),
                            (0.9, -0.22),
                        ],
                    );
                }
            }
        }
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut found = Vec::<Rest>::new();
        for c in candidates {
            if !found.iter().any(|r| (r.x - c.x).abs() < row.gap)
                && !row.stemmed.iter().any(|n| (n.head.x - c.x).abs() < row.gap)
                && !row.whole_heads.iter().any(|n| (n.x - c.x).abs() < row.gap)
            {
                found.push(c);
            }
        }
        found.sort_by(|a, b| a.x.total_cmp(&b.x));
        found
    }

    fn stemmed(&self, row: &Row, scale: f64, lower: i32, upper: i32) -> Vec<Stemmed> {
        let track = &row.grid;
        let mut candidates = vec![];
        for x in (0..self.width).step_by(2) {
            let fraction = (x % 64) as f64 / 64.;
            let (a, b) = track[x / 64];
            let (c, d) = track[x / 64 + 1];
            let g = b + fraction * (d - b);
            let mid = a + fraction * (c - a);
            let x = x as f64;
            for step in lower..=upper {
                let y = mid - f64::from(step) * g * 0.5;
                let normal = self.ink(x + 0.34 * g, y - 0.36 * g) >= 0.43
                    && self.ink(x - 0.34 * g, y + 0.36 * g) >= 0.43;
                let old = self.ink(x - 0.28 * g, y - 0.24 * g) > 0.43
                    && self.ink(x + 0.28 * g, y + 0.24 * g) > 0.43
                    && self.ink(x + 0.2 * g, y - 0.2 * g) + self.ink(x - 0.2 * g, y + 0.2 * g)
                        < 0.65;
                if !normal && !old {
                    continue;
                }
                let mut best = (0., false, x, y);
                for u in [-1., 0., 1.] {
                    for v in [-0.065, 0., 0.065] {
                        let (open, score) = self.slanted(x + u, y + g * v, g, 1.);
                        if score > best.0 {
                            best = (score, open, x + u, y + g * v);
                        }
                        if score > 0.70 && !open && best.0 < 0.9 {
                            let (open, score) = self.slanted(x + u, y + g * v, g, 1.13);
                            if !open && score > best.0 {
                                best = (score, false, x + u, y + g * v);
                            }
                        }
                        if old {
                            let score = self.steep(x + u, y + g * v, g).max(self.wide_half(
                                x + u,
                                y + g * v,
                                g,
                            ));
                            if score > best.0 {
                                best = (score, true, x + u, y + g * v);
                            }
                        }
                    }
                }
                let (score, open, x, y) = best;
                let shifted = score > 0.81
                    && candidates
                        .iter()
                        .rev()
                        .take_while(|other: &&Stemmed| x - other.head.x * scale < 1.6 * g)
                        .any(|other| {
                            other.open == open
                                && (other.head.step - step).abs() == 1
                                && x - other.head.x * scale > 0.88 * g
                        });
                if score < 0.86 && !shifted {
                    continue;
                }
                let mut displaced = false;
                let Some((up, stem_height)) = self.stem(x, y, g, false, None).or_else(|| {
                    // Thin gray stems may fall between sample columns.
                    // Require a longer, continuous run for a faint line.
                    if score > 0.87 {
                        for sign in [1., -1.] {
                            for i in 9..=14 {
                                let u = (x + sign * g * 0.05 * f64::from(i)).round();
                                let column =
                                    |v: i32| self.ink(u, y - sign * g * 0.1 * f64::from(v));
                                if (6..=27).all(|v| column(v) > 0.35)
                                    && (6..=27).map(column).sum::<f64>() > 11.
                                {
                                    let end = (28..=80).find(|&v| column(v) < 0.3).unwrap_or(80);
                                    return Some((sign > 0., end as f64 * 0.1));
                                }
                            }
                        }
                    }
                    if shifted {
                        displaced = true;
                        self.stem(x, y, g, true, None)
                    } else {
                        None
                    }
                }) else {
                    continue;
                };
                if stem_height <= 2.6 && up && ((open && step == -2) || (step == 2 && score < 0.9))
                {
                    continue;
                }
                candidates.push(Stemmed {
                    head: Head {
                        diamond: false,
                        whole_dot: false,
                        x: x / scale,
                        y: y / scale,
                        step,
                        score,
                        accidental: None,
                    },
                    up,
                    displaced,
                    both_stems: self.stem(x, y, g, false, Some(!up)).is_some(),
                    stem_height,
                    joins_next: false,
                    beams: if open || displaced {
                        0
                    } else {
                        self.beams(x, y, g, up, stem_height)
                    },
                    open,
                    dotted: self.dot(x, y, g, step)
                        || (!up && step % 2 == 0 && self.dot(x, y + g, g, step)),
                });
            }
        }
        candidates.sort_by(|a, b| b.head.score.total_cmp(&a.head.score));
        let mut found = Vec::<Stemmed>::new();
        for n in candidates {
            if found.iter().any(|o| {
                (n.head.x - o.head.x).abs() < 0.85 * row.gap
                    && (n.head.step - o.head.step).abs() <= 1
            }) {
                continue;
            }
            found.push(n);
        }
        found.sort_by(|a, b| a.head.x.total_cmp(&b.head.x));
        // Exclude the stem and head of the previous chord from the
        // accidental search, especially for closely spaced eighth notes.
        for i in 0..found.len() {
            let h = found[i].head;
            let space = found[..i]
                .iter()
                .rev()
                .find(|o| h.x - o.head.x > 1.4 * row.gap && (h.step - o.head.step).abs() <= 5)
                .map_or(4.2, |o| {
                    ((h.x - o.head.x) / row.gap
                        - if (o.head.step - h.step).abs() >= 4 {
                            0.90
                        } else {
                            1.18
                        })
                    .min(4.2)
                });
            let (x, y, g) = (h.x * scale, h.y * scale, row.gap * scale);
            // A natural can be tucked under the previous note on a leap.
            found[i].head.accidental = self.accidental_in(x, y, g, space, 3.38).or_else(|| {
                if space < 3.38 {
                    self.accidental(x, y, g).filter(|&v| v == 0)
                } else {
                    None
                }
            });
            if found[i].head.accidental.is_none() && space >= 1.6 && self.double_sharp(x, y, g) {
                found[i].head.accidental = Some(2);
            }
        }
        for i in 1..found.len() {
            let a = found[i - 1];
            let b = found[i];
            if a.up != b.up || a.beams == 0 || b.beams == 0 {
                continue;
            }
            let sign = if a.up { 1. } else { -1. };
            let join = (1..10)
                .filter(|&j| {
                    let t = j as f64 / 10.;
                    let u = (a.head.x * (1. - t) + b.head.x * t + sign * row.gap * 0.55) * scale;
                    let v = (a.head.y * (1. - t) + b.head.y * t
                        - sign * row.gap * (a.stem_height * (1. - t) + b.stem_height * t - 0.25))
                        * scale;
                    self.ink(u, v) > 0.48
                })
                .count();
            found[i - 1].joins_next = join >= 8;
        }
        found
    }

    // Check long sloping beams between stems. A single vertical sample
    // can count a staff line, fingering or ledger line as another beam.
    fn beam_count_between(&self, a: Stemmed, b: Stemmed, gap: f64, scale: f64) -> Option<u32> {
        let sign = if a.up { 1. } else { -1. };
        let span = (b.head.x - a.head.x) / gap;
        if a.up != b.up
            || a.open
            || b.open
            || !(1.7..=4.8).contains(&span)
            || a.stem_height < 2.4
            || b.stem_height < 2.4
        {
            return None;
        }
        let y = |n: Stemmed| n.head.y - sign * gap * n.stem_height;
        if (y(b) - y(a)).abs() > 0.6 * span * gap {
            return None;
        }
        let ink = |t: f64, offset: f64| {
            self.ink(
                (a.head.x + (b.head.x - a.head.x) * t + sign * gap * 0.55) * scale,
                (y(a) + (y(b) - y(a)) * t + sign * offset * gap) * scale,
            )
        };
        let strength = |v: f64| (2..=8).filter(|&i| ink(i as f64 * 0.1, v) > 0.55).count();
        let center = [0.15, 0.25, 0.35, 0.45, 0.55]
            .into_iter()
            .filter(|&v| strength(v) >= 6)
            .max_by_key(|&v| strength(v) - strength(v + 0.48).min(strength(v)))?;
        if strength(center + 0.48) > 3 {
            return None;
        }
        if strength(center + 0.8) >= 6 {
            Some(2)
        } else if strength(center + 0.8) <= 3 {
            Some(1)
        } else {
            None
        }
    }

    // Search the trailing space before a barline for reduced notes.
    // They are kept separate from the metered notehead list.
    fn small_heads(&self, row: &Row, scale: f64, right: usize) -> Vec<Head> {
        let g = row.gap * scale;
        let track = &row.grid;
        let mut heads = vec![];
        let end = (right as f64 * scale).min(self.width as f64) as usize;
        for px in end.saturating_sub((6. * g) as usize)..end {
            let x = px as f64;
            if row
                .stemmed
                .iter()
                .any(|h| (h.head.x * scale - x).abs() < 0.75 * g)
            {
                continue;
            }
            let (a, b) = track[px / 64];
            let (c, d) = track[px / 64 + 1];
            let t = (px % 64) as f64 / 64.;
            let gap = b + t * (d - b);
            for step in -8..=9 {
                let mid = a + t * (c - a) - gap * step as f64 * 0.5;
                if self.ink(x, mid) < 0.5 {
                    continue;
                }
                for dy in [-0.06, 0., 0.06] {
                    let y = mid + gap * dy;
                    let small = gap * 0.72;
                    let (open, score) = self.slanted(x, y, small, 1.);
                    if open
                        || score < 0.79
                        || !(4..=8).any(|u| {
                            (5..=19)
                                .filter(|v| {
                                    self.ink(
                                        (x + u as f64 * 0.1 * small).round(),
                                        y - *v as f64 * 0.1 * small,
                                    ) > 0.28
                                })
                                .count()
                                >= 13
                        })
                    {
                        continue;
                    }
                    heads.push(Head {
                        x: x / scale,
                        y: y / scale,
                        step,
                        score,
                        whole_dot: false,
                        diamond: false,
                        accidental: None,
                    });
                }
            }
        }
        heads.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut found = vec![];
        for h in heads {
            if !found
                .iter()
                .any(|n: &Head| (h.x - n.x).abs() < row.gap * 0.68)
            {
                found.push(h);
            }
        }
        found.sort_by(|a, b| a.x.total_cmp(&b.x));
        // Require two continuous beams with a white channel between them.
        if found.len() < 2 {
            return vec![];
        }
        let first = found[0];
        let last = found.last().unwrap();
        let span = (last.x - first.x) * scale;
        for h in 18..=42 {
            for slope in -6..=6 {
                let hits = (1..20)
                    .filter(|&i| {
                        let t = i as f64 / 20.;
                        let x = first.x * scale + 0.38 * g + t * span;
                        let y =
                            first.y * scale - 0.1 * g * h as f64 + 0.05 * span * slope as f64 * t;
                        self.ink(x, y) > 0.55
                            && self.ink(x, y + 0.52 * g) > 0.55
                            && self.ink(x, y + 0.26 * g) < 0.45
                    })
                    .count();
                if hits >= 13 {
                    return found;
                }
            }
        }
        vec![]
    }

    fn heads(&self, row: &Row, scale: f64) -> Vec<Head> {
        let track = &row.grid;
        let mut matches = vec![];
        let border = (row.gap * scale) as usize;
        for x in (border..self.width.saturating_sub(border)).step_by(2) {
            let fraction = (x % 64) as f64 / 64.;
            let (y0, g0) = track[x / 64];
            let (y1, g1) = track[x / 64 + 1];
            let mid = y0 + (y1 - y0) * fraction;
            let gap = g0 + (g1 - g0) * fraction;
            for step in -10..=10 {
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
                if best.0 > 0.55 && best.0 < 0.925 && self.dot_size(x, y, gap, step, false) {
                    for dx in [-1., 0., 1.] {
                        for dy in [-0.12, 0., 0.12] {
                            let sample =
                                |u: f64, v: f64| self.ink(x + dx + u * gap, y + (dy + v) * gap);
                            let mut score = 0.;
                            for sign in [-1., 1.] {
                                for v in [-0.24, -0.17, 0.17, 0.24] {
                                    score += sample(sign * 0.62, v) + 1.
                                        - sample(sign * 0.1 + v * 0.32, v);
                                    score += 1. - sample(sign * 1.03, v);
                                }
                                score += sample(0., sign * 0.46);
                            }
                            let score = score / 26. - 0.08;
                            if score > best.0 {
                                best = (score, x + dx, y + dy * gap);
                            }
                        }
                    }
                }
                let mut wide = false;
                if best.0 < 0.925
                    && self.ink(x - 0.63 * gap, y - 0.21 * gap) > 0.55
                    && self.ink(x + 0.63 * gap, y + 0.21 * gap) > 0.55
                {
                    for dx in [-1., 0., 1.] {
                        for dy in [-0.08, 0., 0.08] {
                            let score = self.wide_whole(x + dx, y + dy * gap, gap);
                            if score > 0.93
                                && score > best.0
                                && (self.dot(x + dx, y + dy * gap, gap, step)
                                    || (step % 2 == 0
                                        && self.dot(x + dx, y + (dy + 1.) * gap, gap, step)))
                            {
                                best = (score, x + dx, y + dy * gap);
                                wide = true;
                            }
                        }
                    }
                }
                if best.0 > 0.74 {
                    let dotted = wide || self.dot(best.1, best.2, gap, step);
                    matches.push(Head {
                        diamond: false,
                        whole_dot: dotted,
                        step,
                        x: best.1 / scale,
                        y: best.2 / scale,
                        score: best.0,
                        accidental: None,
                    });
                }
            }
        }
        // Thick staff lines reduce the aperture score of whole notes.
        // Only relax the threshold for vertically aligned dotted chords.
        let dots: Vec<_> = matches
            .iter()
            .filter(|h| h.whole_dot && h.score > 0.84)
            .copied()
            .collect();
        matches.retain(|h| {
            h.score > 0.925
                || (h.whole_dot
                    && h.score > 0.84
                    && dots.iter().any(|d| {
                        (d.x - h.x).abs() < row.gap * 0.24 && (d.step - h.step).abs() >= 2
                    }))
        });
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
        // Accidentals in a dense chord may occupy several columns.
        for i in 0..result.len() {
            let h = result[i];
            if h.accidental.is_none()
                && result
                    .iter()
                    .filter(|other| {
                        other.accidental.is_some() && (other.x - h.x).abs() < row.gap * 1.5
                    })
                    .count()
                    >= 2
            {
                result[i].accidental =
                    self.accidental_in(h.x * scale, h.y * scale, row.gap * scale, 4.2, 4.2);
            }
        }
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
// A faded scan may have no solid black pixels even inside a filled
// notehead. Estimate ink level from the darker portion of each page,
// independently of blank margins. Leave high-contrast input alone.
fn normalize(data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let mut hist = [0usize; 128];
    for &p in data.iter().step_by(7) {
        if p < 128 {
            hist[p as usize] += 1;
        }
    }
    let total = hist.iter().sum::<usize>();
    if total < 100 || hist[..6].iter().sum::<usize>() * 10 >= total {
        return data.into();
    }
    let mut sum = 0;
    let black = hist
        .iter()
        .position(|&n| {
            sum += n;
            sum * 4 >= total
        })
        .unwrap_or(0)
        .min(80);
    let lut: [u8; 256] =
        std::array::from_fn(|n| (255 * n.saturating_sub(black) / (255 - black)) as u8);
    data.iter()
        .map(|&v| lut[v as usize])
        .collect::<Vec<_>>()
        .into()
}

// The same ledger-line head can fall within both hands' search ranges.
// Prefer the nearer staff only if the stem also joins a chord there.
fn discard_duplicate_heads(rows: &mut [Row]) {
    if rows.len() < 2 {
        return;
    }
    let solo = rows.len() == 2;
    let (high, low) = rows.split_at_mut(rows.len() - 1);
    let upper = high.last_mut().unwrap();
    let lower = &mut low[0];
    let supported = |row: &Row, n: &Stemmed| {
        row.stemmed.iter().any(|a| {
            (a.head.x - n.head.x).abs() < 0.38 * row.gap
                && (a.head.y - n.head.y).abs() < 0.34 * row.gap
                && (a.head.step.abs() + 2 <= n.head.step.abs()
                    || (solo && a.head.step.abs() <= 9 && n.head.step.abs() >= 8))
                && a.up == n.up
                && a.open == n.open
                && row.stemmed.iter().any(|b| {
                    a.head.step != b.head.step
                        && a.up == b.up
                        && a.open == b.open
                        && b.head.step.abs() < a.head.step.abs()
                        && (b.head.x - a.head.x).abs() < 0.45 * row.gap
                })
        })
    };
    upper.stemmed.retain(|n| {
        (n.head.step > -9 || n.up) && !(solo && n.head.step <= -8) || !supported(lower, n)
    });
    lower
        .stemmed
        .retain(|n| n.head.step < 9 || !n.up || !supported(upper, n));
}

pub fn detect(layout: &mut Layout, data: &[u8], width: usize) {
    let data = normalize(data);
    let raster = Raster {
        width,
        height: data.len() / width,
        data: &data,
    };
    let scale = width as f64 / layout.width as f64;
    for (idx, row) in layout.staves.iter_mut().enumerate() {
        row.grid = raster.track(row, scale);
        row.treble_clef = raster.treble(row, scale);
        row.whole_heads = raster.heads(row, scale);
        let bottom = layout.systems.iter().any(|s| s.last_staff == idx + 1);
        let right = layout.systems.iter().any(|s| s.last_staff == idx + 2);
        if !bottom && !right {
            row.crosses = raster.crosses(row, scale);
        }
        row.stemmed = raster.stemmed(
            row,
            scale,
            if bottom {
                -16
            } else if right {
                -13
            } else {
                -10
            },
            if right { 15 } else { 10 },
        );
        row.rests = raster.rests(row, scale);
        row.measure_rests = raster.measure_rests(row, scale);
        if !bottom && !right {
            let mut diamonds = raster.diamonds(row, scale);
            // A beam passing over the middle staff line can mimic a
            // half rest. Suppress it only between adjacent beamed heads.
            row.rests.retain(|r| {
                r.duration != 16
                    || !diamonds.windows(2).any(|pair| {
                        let [a, b] = [pair[0], pair[1]];
                        a.head.x < r.x
                            && r.x < b.head.x
                            && b.head.x - a.head.x < 4. * row.gap
                            && a.up == b.up
                            && a.beams > 0
                            && b.beams > 0
                    })
            });
            row.stemmed.append(&mut diamonds);
            row.stemmed.sort_by(|a, b| a.head.x.total_cmp(&b.head.x));
        }
    }
    for s in &mut layout.systems {
        if matches!(s.last_staff + 1 - s.first_staff, 2 | 4 | 6 | 8) {
            let rows = &mut layout.staves[s.first_staff - 1..s.last_staff];
            // The curl of a treble clef and the loop of a flat can look
            // like hollow heads. Use the system bar to bound this region.
            if let Some(left) = s.left_bar {
                for row in rows.iter_mut() {
                    row.stemmed
                        .retain(|h| h.head.x > left as f64 + 4.5 * row.gap);
                    row.whole_heads
                        .retain(|h| h.x > left as f64 + 4.5 * row.gap);
                }
            }
            discard_duplicate_heads(rows);
            if rows.len() == 2 {
                for row in rows.iter_mut() {
                    for n in &mut row.stemmed {
                        if n.open && !n.dotted && raster.engraved_dot(n, row.gap, scale) {
                            n.dotted = true;
                        }
                    }
                    let counts: Vec<_> = row
                        .stemmed
                        .windows(2)
                        .map(|p| raster.beam_count_between(p[0], p[1], row.gap, scale))
                        .collect();
                    // Six equally spaced eighths can be printed under
                    // one beam with fingering numbers and ledger lines.
                    for start in 0..row.stemmed.len().saturating_sub(5) {
                        let group = &row.stemmed[start..start + 6];
                        let links = &counts[start..start + 5];
                        if links.iter().filter(|&&n| n == Some(1)).count() >= 3
                            && !links.contains(&Some(2))
                            && group
                                .iter()
                                .all(|n| n.up == group[0].up && n.beams > 0 && !n.dotted && !n.open)
                            && group.windows(2).all(|p| {
                                (1.8..3.3).contains(&((p[1].head.x - p[0].head.x) / row.gap))
                            })
                        {
                            for n in &mut row.stemmed[start..start + 6] {
                                n.beams = 1;
                            }
                        }
                    }
                    let mut i = 0;
                    while i < counts.len() {
                        let Some(value) = counts[i] else {
                            i += 1;
                            continue;
                        };
                        let start = i;
                        while counts.get(i) == Some(&Some(value)) {
                            i += 1;
                        }
                        if i - start >= 3
                            && row.stemmed[start..=i]
                                .iter()
                                .all(|n| n.beams > 0 && !n.dotted)
                        {
                            for n in &mut row.stemmed[start..=i] {
                                n.beams = value;
                            }
                        }
                    }
                }
                // Coincident stems can span an entire grand staff.
                // Reject only when both ends are supported by noteheads.
                s.bar_ends.retain(|&x| {
                    !rows.iter().all(|r| {
                        r.stemmed.iter().any(|n| {
                            let distance = (x as f64 - n.head.x) / r.gap;
                            distance.abs() < 0.95 && n.stem_height > 2.5
                        })
                    })
                });
            }
            let top = rows.len() - 2;
            for &right in &s.bar_ends {
                let candidates = raster.small_heads(&rows[top], scale, right);
                if candidates.len() >= 2 {
                    rows[top].small_heads.extend(candidates);
                }
            }
            for k in rows.len() - 2..rows.len() {
                rows[k].clef_changes = raster.changes(&rows[k], scale);
                if rows.len() > 2
                    && let Some(is_g) = raster.piano_clef(rows, scale, k)
                {
                    rows[k].treble_clef = is_g;
                }
            }
            let mut left = 0;
            for &x in &s.bar_ends {
                s.signatures.push(raster.signature(rows, scale, left, x));
                let symbol = raster.meter_symbol(rows, scale, left, x);
                s.meters.push(symbol.map(|s| s.0));
                s.meter_positions.push(symbol.map(|s| s.1));
                if let Some((meter, at)) = symbol {
                    let margin = if meter.0 >= 10 { 1.55 } else { 0.85 };
                    for row in rows.iter_mut() {
                        row.whole_heads.retain(|n| {
                            (n.x - at).abs() > margin * row.gap && (left != 0 || n.x > at)
                        });
                        row.stemmed
                            .retain(|n| (n.head.x - at).abs() > margin * row.gap);
                        row.rests.retain(|n| (n.x - at).abs() > margin * row.gap);
                    }
                }
                left = x;
            }
            if left > 0 {
                s.trailing_cancellation =
                    raster.signature(rows, scale, left, layout.width) == Some(0);
            }
        }
    }
    let found: Vec<_> = layout
        .staves
        .iter()
        .flat_map(|r| r.whole_heads.iter().copied())
        .collect();
    for (idx, r) in layout.staves.iter_mut().enumerate() {
        r.whole_heads.retain(|c| {
            !found.iter().any(|other| {
                other.step.abs() < c.step.abs()
                    && (other.x - c.x).abs() < 0.5 * r.gap
                    && (other.y - c.y).abs() < 0.4 * r.gap
            })
        });
        let mut notes: Vec<_> = r
            .stemmed
            .iter()
            .map(|s| s.head)
            .chain(r.whole_heads.iter().copied())
            .collect();
        notes.sort_by(|a, b| a.x.total_cmp(&b.x));
        if let Some(system) = layout
            .systems
            .iter()
            .find(|s| idx + 1 >= s.first_staff && idx + 2 < s.last_staff)
            && let Some(&right) = system.bar_ends.last()
            && let (Some(&first), Some(&last)) = (notes.first(), notes.last())
        {
            let incoming = (9..=20)
                .map(|v| {
                    let start = Head {
                        x: first.x - v as f64 * r.gap / 4.,
                        ..first
                    };
                    raster.tie_score(start, first, r.gap, scale)
                })
                .fold(0., f64::max);
            let outgoing = raster.tie_score(
                last,
                Head {
                    x: right as f64,
                    ..last
                },
                r.gap,
                scale,
            );
            r.incoming_arc = Some((first.x, incoming));
            r.outgoing_arc = Some((last.x, outgoing));
        }
        for (i, &a) in notes.iter().enumerate() {
            if let Some(&b) = notes[i + 1..].iter().take(4).find(|b| b.step == a.step) {
                let score = raster.tie_score(a, b, r.gap, scale);
                if score >= 0.64 {
                    r.tie_candidates.push((a.x, b.x, score));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_grid_recovers_offset_with_one_obscured_line() {
        let mut pixels = vec![255; 160 * 160];
        for y in [55, 71, 103, 119] {
            pixels[160 * y + 15..160 * y + 145].fill(0);
        }
        for y in 65..115 {
            pixels[y * 160 + 78..y * 160 + 83].fill(0);
        }
        let raster = Raster {
            data: &pixels,
            width: 160,
            height: 160,
        };
        let (mid, gap) = raster.local_grid(80., 80., 16.).unwrap();
        assert!((mid - 87.).abs() < 0.1);
        assert!((gap - 16.).abs() < 0.1);
        assert!(raster.local_grid(80., 20., 16.).is_none());
    }
    #[test]
    fn large_dot_needs_a_clear_margin() {
        let mut pixels = vec![255; 100 * 100];
        for y in 45i32..=55 {
            for x in 69i32..=79 {
                if (x - 74).pow(2) + (y - 50).pow(2) <= 25 {
                    pixels[(100 * y + x) as usize] = 0;
                }
            }
        }
        let dot_detected = |data: &[u8]| {
            Raster {
                data,
                width: 100,
                height: 100,
            }
            .dot(50., 50., 20., 1)
        };
        assert!(dot_detected(&pixels));
        for y in 10..90 {
            pixels[y * 100 + 72..y * 100 + 77].fill(0);
        }
        assert!(!dot_detected(&pixels));
    }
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
