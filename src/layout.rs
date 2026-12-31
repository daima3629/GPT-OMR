use crate::pdf::{Glyph, Line, Page};
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub const PIANO: usize = 4;
pub const NAMES: [&str; 5] = ["Soprano", "Alto", "Tenor", "Bass", "Piano"];
pub type Warnings = BTreeSet<&'static str>;

#[derive(Clone, Debug)]
pub struct Staff {
    pub left: f64,
    pub right: f64,
    pub mid: f64,
    pub gap: f64,
    pub part: usize,
    pub sub: usize,
    pub clefs: Vec<(f64, char)>,
}
impl Staff {
    pub fn clef(&self, x: f64) -> char {
        self.clefs
            .iter()
            .rev()
            .find(|c| c.0 <= x)
            .or(self.clefs.first())
            .map_or('&', |c| c.1)
    }
    pub fn pitch(&self, x: f64, y: f64) -> i32 {
        let center = match self.clef(x) {
            'V' => 27,
            '?' => 22,
            _ => 34,
        };
        center + ((self.mid - y) * 2. / self.gap).round() as i32
    }
    fn top(&self) -> f64 {
        self.mid - 2. * self.gap
    }
    fn bottom(&self) -> f64 {
        self.mid + 2. * self.gap
    }
}

fn staves(lines: &[Line]) -> Vec<Staff> {
    let mut runs: BTreeMap<(i32, i32), Vec<f64>> = BTreeMap::new();
    for l in lines {
        if l.end - l.x > 28. && l.bottom - l.top < 0.02 {
            runs.entry(((l.x * 10.).round() as i32, (l.end * 10.).round() as i32))
                .or_default()
                .push(l.top);
        }
    }
    let mut found = vec![];
    for ((a, b), mut heights) in runs {
        heights.sort_by(f64::total_cmp);
        heights.dedup();
        for slice in heights.windows(5) {
            let gap = (slice[4] - slice[0]) / 4.;
            if gap > 2.
                && gap < 6.
                && (1..4).all(|i| (slice[i] - slice[0] - gap * i as f64).abs() < 0.15)
            {
                found.push(Staff {
                    left: a as f64 / 10.,
                    right: b as f64 / 10.,
                    mid: slice[0] + 2. * gap,
                    gap,
                    part: 0,
                    sub: 1,
                    clefs: vec![],
                });
            }
        }
    }
    found.sort_by(|a, b| a.mid.total_cmp(&b.mid));
    let mut rows: Vec<Staff> = vec![];
    for r in found {
        if let Some(last) = rows
            .last_mut()
            .filter(|last| (last.mid - r.mid).abs() < 0.2)
        {
            last.left = last.left.min(r.left);
            last.right = last.right.max(r.right);
        } else {
            rows.push(r)
        }
    }
    rows
}

pub struct System {
    pub rows: Vec<Staff>,
    pub bars: Vec<f64>,
    pub warnings: Warnings,
}

pub fn systems(page: &Page) -> Result<Vec<System>> {
    let rows = staves(&page.lines);
    ensure!(!rows.is_empty(), "No five-line staves detected");
    let mut vertical: Vec<_> = page
        .lines
        .iter()
        .filter(|l| l.vertical() && l.bottom - l.top > 25.)
        .collect();
    vertical.sort_by(|a, b| a.x.total_cmp(&b.x));
    let bottom_at = |r: &Staff| {
        vertical
            .iter()
            .filter(|l| (l.x - r.left).abs() < 1. && (l.top - r.top()).abs() < 0.6)
            .map(|l| l.bottom)
            .max_by(f64::total_cmp)
    };
    let mut remaining = rows.as_slice();
    let mut result = vec![];
    while let Some(first) = remaining.first() {
        // A partial vocal staff may start to the right of the piano's system bar.
        let anchor = remaining
            .iter()
            .find(|r| r.left <= first.left && r.mid - first.mid <= 150. && bottom_at(r).is_some())
            .filter(|r| r.left < first.left)
            .unwrap_or(first);
        let bottom = bottom_at(anchor).unwrap_or_else(|| first.bottom());
        let n = remaining.partition_point(|r| r.mid < bottom);
        ensure!(n > 0, "Invalid system boundary");
        let mut group = remaining[..n].to_vec();
        remaining = &remaining[n..];
        let last = &group[n - 1];
        let mut ends: Vec<_> = vertical
            .iter()
            .filter(|l| {
                l.x > anchor.left + 10.
                    && (l.bottom - bottom).abs() < 0.6
                    && l.top < last.mid - 3. * last.gap
                    && group.iter().any(|r| (l.top - r.top()).abs() < 0.5)
            })
            .map(|l| l.x)
            .collect();
        if ends.is_empty() {
            ends.extend(
                page.lines
                    .iter()
                    .filter(|l| {
                        l.vertical()
                            && l.x > first.left + 10.
                            && (l.top - first.top()).abs() < 0.4
                            && (l.bottom - first.bottom()).abs() < 0.4
                    })
                    .map(|l| l.x),
            );
            ends.sort_by(f64::total_cmp);
        }
        let mut bars = vec![anchor.left];
        for x in ends {
            if x - bars[bars.len() - 1] > 6. {
                bars.push(x)
            }
        }
        if last.right - bars[bars.len() - 1] > 45. {
            bars.push(last.right)
        }
        ensure!(bars.len() > 1, "No usable measure boundaries");
        let warnings = identify(&mut group, &page.glyphs, &page.lines)?;
        result.push(System {
            rows: group,
            bars,
            warnings,
        });
    }
    Ok(result)
}

fn identify(rows: &mut [Staff], glyphs: &[Glyph], lines: &[Line]) -> Result<Warnings> {
    let mut warnings = Warnings::new();
    for r in rows.iter_mut() {
        for g in glyphs.iter().filter(|g| "&V?".contains(g.code)) {
            let offset = if g.code == '?' { -r.gap } else { r.gap };
            if (g.y - r.mid - offset).abs() < 0.5 {
                r.clefs.push((g.x, g.code))
            }
        }
        if r.clefs.is_empty() {
            r.clefs.push((r.left, '&'));
            warnings.insert("inferred clef");
        }
    }
    let n = rows.len();
    let piano = n >= 2
        && lines.iter().any(|l| {
            l.vertical()
                && l.end - l.x < 0.02
                && l.x > rows[n - 1].left + 10.
                && (l.top - rows[n - 2].top()).abs() < 0.6
                && (l.bottom - rows[n - 1].bottom()).abs() < 0.6
        });
    let voices = if piano {
        rows[n - 2].part = PIANO;
        rows[n - 1].part = PIANO;
        rows[n - 1].sub = 2;
        n - 2
    } else {
        warnings.insert("check instrumentation");
        n
    };
    ensure!(voices <= 8, "More than eight vocal staves");
    for i in 0..voices {
        let r = &rows[i];
        let mut part = match (voices, r.clefs[0].1) {
            (4, _) => i,
            (8, _) => i / 2,
            (_, 'V') => 2,
            (_, '?') => 3,
            _ => {
                let paired = i == 1
                    && lines.iter().any(|l| {
                        l.end - l.x < 0.02
                            && l.x < r.left
                            && (l.top - rows[0].top()).abs() < 0.6
                            && (l.bottom - r.bottom()).abs() < 0.6
                    });
                usize::from(i > 0 && !paired && r.left <= rows[0].left + 2.)
            }
        };
        if i > 0 && voices >= 4 && r.left > rows[0].left + 5. {
            part = rows[i - 1].part;
            let left = r.left;
            let inherited = rows[i - 1].clef(left);
            rows[i].clefs.retain(|c| c.0 > left);
            rows[i].clefs.insert(0, (left, inherited));
            warnings.insert("partial staff");
        }
        rows[i].part = part;
        rows[i].sub = 1 + rows[..i].iter().filter(|r| r.part == part).count();
        if rows[i].sub > 2 || voices < 4 {
            warnings.insert("check vocal assignment");
        }
    }
    Ok(warnings)
}
