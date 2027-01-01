use crate::layout::{Staff, System, Warnings};
use crate::pdf::{Glyph, Line, Page, Point};
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Event {
    pub x: f64,
    pub y: f64,
    pub row: usize,
    pub lane: usize,
    pub symbol: char,
    pub pitch: Option<i32>,
    pub alter: i32,
    pub duration: u32,
    pub dotted: bool,
    pub triplet: bool,
    pub start: u32,
    pub voice: usize,
    pub stem: Option<usize>,
    pub explicit: bool,
    pub arc: bool,
    pub tied_in: bool,
    pub tied_out: bool,
}

#[derive(Default)]
pub struct State {
    pub meter: Option<(u32, u32)>,
    pub fifths: i32,
}
pub struct Measure {
    pub tick_scale: u32,
    pub page: u32,
    pub system: usize,
    pub left: f64,
    pub right: f64,
    pub meter: (u32, u32),
    pub fifths: i32,
    pub rows: Vec<Staff>,
    pub events: Vec<Event>,
    pub warnings: Warnings,
}
pub const STEPS: &[u8] = b"CDEFGAB";
pub fn step(pitch: i32) -> char {
    STEPS[pitch.rem_euclid(7) as usize] as char
}

fn meter(row: &Staff, glyphs: &[Glyph], left: f64) -> Option<(u32, u32)> {
    let mut top = String::new();
    let mut bottom = String::new();
    for g in glyphs {
        if g.x < left + 55.
            && (g.code.is_ascii_digit() || g.code == '.')
            && ((g.y - row.mid).abs() - row.gap).abs() < 0.35
        {
            if g.y < row.mid {
                top.push(g.code)
            } else {
                bottom.push(g.code)
            }
        }
    }
    let beats: f64 = top.parse().ok()?;
    let unit: u32 = bottom.parse().ok()?;
    if !(0. < beats && beats <= 32.) || !matches!(unit, 2 | 4 | 8 | 16) {
        return None;
    }
    if beats.fract() == 0. {
        Some((beats as u32, unit))
    } else if beats.fract() == 0.5 {
        Some(((beats * 2.) as u32, unit * 2))
    } else {
        None
    }
}

fn alteration(code: char) -> i32 {
    match code {
        '#' => 1,
        'b' => -1,
        _ => 0,
    }
}
fn signature(rows: &[Staff], glyphs: &[Glyph], left: f64, previous: i32) -> i32 {
    let initial = rows.iter().any(|r| (r.left - left).abs() < 1.);
    let active: Vec<_> = rows
        .iter()
        .filter(|r| r.left <= left + 1. && r.right > left + 1.)
        .collect();
    let min = if initial {
        active.len() / 2 + 1
    } else {
        active.len()
    }
    .max(2);
    let mut signs: BTreeMap<(i32, char), BTreeSet<usize>> = BTreeMap::new();
    for g in glyphs
        .iter()
        .filter(|g| "#bn".contains(g.code) && g.x > left && g.x < left + 47.)
    {
        for (i, r) in active.iter().enumerate() {
            if (r.mid - g.y).abs() < r.gap * 3. && g.x >= r.left && g.x <= r.right {
                signs
                    .entry(((g.x * 10.).round() as i32, g.code))
                    .or_default()
                    .insert(i);
            }
        }
    }
    let repeated: Vec<_> = signs
        .into_iter()
        .filter(|(_, set)| set.len() >= min)
        .map(|(k, _)| k)
        .collect();
    let fallback = if initial { 0 } else { previous };
    let Some(&(first, code)) = repeated.first() else {
        return fallback;
    };
    if first as f64 / 10. - left > if initial { 20. } else { 5. } {
        return previous;
    }
    if !initial
        && repeated.iter().all(|s| s.1 == 'n')
        && repeated.len() < previous.unsigned_abs() as usize
    {
        return previous;
    }
    if code != 'n' {
        let expected = if code == 'b' { 'B' } else { 'F' };
        for g in glyphs
            .iter()
            .filter(|g| g.code == code && (g.x * 10.).round() as i32 == first)
        {
            if active
                .iter()
                .any(|r| (g.y - r.mid).abs() < 3. * r.gap && step(r.pitch(g.x, g.y)) != expected)
            {
                return fallback;
            }
        }
    }
    let mut key = 0;
    let mut last = first;
    for (pos, code) in repeated {
        if pos - last > 50 {
            break;
        }
        key += alteration(code);
        last = pos;
    }
    key.clamp(-7, 7)
}

fn beam_edge(points: &[Point]) -> Option<[f64; 4]> {
    let mut pts: [Point; 4] = points.try_into().ok()?;
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let [(a, b), (a2, b2), (c, d), (c2, d2)] = pts;
    (c - a > 2. && (a - a2).abs() < 0.1 && (c - c2).abs() < 0.1 && b2 - b > 1. && b2 - b < 3.5)
        .then_some([a, (b + b2) / 2., c, (d + d2) / 2.])
}

fn find_stem(g: &Glyph, gap: f64, lines: &[Line]) -> Option<usize> {
    let mut best = None;
    let mut cost = f64::INFINITY;
    for (i, l) in lines.iter().enumerate() {
        if !l.vertical()
            || l.bottom - l.top <= 5.
            || (l.x - g.x).abs() > 1.5 * gap
            || g.y < l.top - 0.3 * gap
            || g.y > l.bottom + 0.3 * gap
        {
            continue;
        }
        for (sign, tip, edge, offset) in [(1., l.top, l.bottom, 1.22), (-1., l.bottom, l.top, 0.06)]
        {
            let error = (l.x - g.x - offset * gap).abs();
            let distance = (g.y - edge).abs();
            let score = if error < 0.24 * gap && (g.y - tip) * sign > gap {
                error + distance * 0.012
            } else if distance < gap && (l.x - g.x - (1.22 - offset) * gap).abs() < 0.22 * gap {
                gap
            } else {
                continue;
            };
            if score < cost {
                cost = score;
                best = Some(i)
            }
        }
    }
    best
}

fn flags(line: Line, gap: f64, beams: &[[f64; 4]], glyphs: &[Glyph]) -> usize {
    let mut count = 0;
    for (dir, tip) in [(1., line.top), (-1., line.bottom)] {
        let mut levels = BTreeSet::new();
        for &[a, b, c, d] in beams {
            if a - 0.45 <= line.x && line.x <= c + 0.45 {
                let center = b + (d - b) * (line.x - a) / (c - a);
                let dist = (center - tip) * dir / gap;
                if dist > -0.5 && dist < 2.55 {
                    levels.insert((dist / 0.88).round() as i32);
                }
            }
        }
        count = count.max(levels.len());
        for g in glyphs {
            if "jJrR".contains(g.code)
                && (g.x - line.x).abs() < 0.25 * gap
                && (g.y - tip).abs() < 1.4 * gap
            {
                count = count.max(if "rR".contains(g.code) { 2 } else { 1 });
            }
        }
    }
    count.min(3)
}

fn octave_brackets(page: &Page, rows: &[Staff]) -> Vec<(usize, f64, f64)> {
    let mut brackets = vec![];
    for g in page.glyphs.iter().filter(|g| g.code == '$') {
        for points in &page.curves {
            if let &[(a, b), (c, d), (end, hook)] = points.as_slice()
                && a > g.x
                && a - g.x < 19.
                && (b - g.y).abs() < 8.
                && (b - d).abs() < 0.2
                && (c - end).abs() < 0.2
                && hook > d + 3.
                && let Some(i) = rows.iter().position(|r| r.mid > g.y && r.mid - g.y < 42.)
            {
                brackets.push((i, g.x, end));
            }
        }
    }
    brackets
}

impl Measure {
    pub fn length(&self) -> u32 {
        self.meter.0 * 32 * self.tick_scale / self.meter.1
    }
    fn decode(&mut self, page: &Page, glyphs: &[Glyph]) -> Result<()> {
        let beams: Vec<_> = page.curves.iter().filter_map(|p| beam_edge(p)).collect();
        let brackets = octave_brackets(page, &self.rows);
        let mut accidentals = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let key = if self.fifths > 0 {
            "FCGDAEB"
        } else {
            "BEADGCF"
        };
        let key = &key[..self.fifths.unsigned_abs() as usize];
        for g in glyphs {
            let symbol = g.code;
            let mut duration = match symbol {
                '!' | '∑' => self.length(),
                'Ó' => 16,
                'Œ' => 8,
                '‰' => 4,
                '"' | '≈' => 2,
                'w' | '%' => 32,
                '˙' => 16,
                'œ' | '¿' => 8,
                _ => continue,
            };
            let (x, y) = (g.x, g.y);
            let Some((i, row)) = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.left - 1. <= x && r.right + 1. >= x)
                .min_by(|(_, a), (_, b)| (a.mid - y).abs().total_cmp(&(b.mid - y).abs()))
            else {
                continue;
            };
            let gap = row.gap;
            let mut event = Event {
                x,
                y,
                row: i,
                lane: i,
                symbol,
                voice: 1,
                ..Event::default()
            };
            if "œ˙w%¿".contains(symbol) {
                if !seen.insert(((x * 100.).round() as i32, (y * 100.).round() as i32, symbol)) {
                    self.warnings.insert("duplicate notehead");
                    continue;
                }
                let mut pitch = row.pitch(x, y);
                ensure!(
                    (0..70).contains(&pitch),
                    "Unsupported pitch outside octaves 0-9"
                );
                if let Some(mark) = glyphs.iter().rev().find(|a| {
                    "#bnN".contains(a.code)
                        && (y - a.y).abs() < 0.22 * gap
                        && x - a.x > 0.5 * gap
                        && x - a.x < 3. * gap
                }) {
                    accidentals.insert((i, pitch), alteration(mark.code));
                    event.explicit = true;
                }
                let default = if key.contains(step(pitch)) {
                    self.fifths.signum()
                } else {
                    0
                };
                event.alter = *accidentals.get(&(i, pitch)).unwrap_or(&default);
                if brackets
                    .iter()
                    .any(|&(staff, start, end)| i == staff && start <= x && x < end)
                {
                    pitch += 7;
                    self.warnings.insert("verify octave bracket");
                }
                event.pitch = Some(pitch);
                event.stem = find_stem(g, gap, &page.lines);
                if "œ¿".contains(symbol) {
                    if let Some(idx) = event.stem {
                        duration >>= flags(page.lines[idx], gap, &beams, glyphs);
                    } else {
                        self.warnings.insert("unmatched stem");
                    }
                }
                event.arc = page.curves.iter().any(|p| {
                    p.len() == 5
                        && (p[0].1 - p[1].1).abs() < 0.4
                        && p[1].0 - p[0].0 > 3.
                        && (p[1].0 - x).abs() < gap
                        && (p[1].1 - y).abs() > 0.28 * gap
                        && (p[1].1 - y).abs() < 1.35 * gap
                });
            }
            if symbol == '∑' {
                event.symbol = '!'
            }
            if event.symbol != '!'
                && glyphs.iter().any(|a| {
                    a.code == '˜'
                        && a.x - x > gap
                        && a.x - x < 3.25 * gap
                        && (y - a.y).abs() < 0.65 * gap
                })
            {
                duration += duration / 2;
                event.dotted = true;
            }
            event.duration = duration;
            self.events.push(event);
        }
        Ok(())
    }
}

pub fn recognize(
    page: &Page,
    number: u32,
    index: usize,
    system: System,
    state: &mut State,
) -> Result<Vec<Measure>> {
    let mut measures = vec![];
    let rows = system.rows;
    let first = &rows[0];
    let last = &rows[rows.len() - 1];
    for pair in system.bars.windows(2) {
        let (left, right) = (pair[0], pair[1]);
        let glyphs: Vec<_> = page
            .glyphs
            .iter()
            .copied()
            .filter(|g| left <= g.x && g.x < right && first.mid - 30. < g.y && g.y < last.mid + 30.)
            .collect();
        state.meter = meter(last, &glyphs, left).or(state.meter);
        state.fifths = signature(&rows, &glyphs, left, state.fifths);
        let mut m = Measure {
            tick_scale: 1,
            page: number,
            system: index,
            left,
            right,
            meter: state.meter.unwrap_or((4, 4)),
            fifths: state.fifths,
            rows: rows.clone(),
            events: vec![],
            warnings: system.warnings.clone(),
        };
        if state.meter.is_none() {
            m.warnings.insert("assumed 4/4");
        }
        m.decode(page, &glyphs)?;
        crate::rhythm::schedule(&mut m, &page.lines);
        measures.push(m);
    }
    Ok(measures)
}
