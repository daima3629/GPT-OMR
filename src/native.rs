//! Standalone experimental reader for regular six-staff choir systems.
//! The scan interpreter and vector reader share the same MusicXML writer.
use crate::{
    heads::Head,
    keys::alter,
    layout::Staff,
    recognition::{Event, Measure, step},
    scan::{Layout, Row},
};
use anyhow::{Result, ensure};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};

fn lane(m: &mut Measure, row: &Row, i: usize) {
    let from = m.events.len();
    let in_bar = |h: &Head| h.x > m.left + 0.55 * row.gap && h.x < m.right - 0.55 * row.gap;
    let mut pitches = BTreeMap::new();
    let center = m.rows[i].pitch(0., row.mid);
    let mut event = |h: Head, start, duration, dotted, voice| {
        let pitch = center + h.step;
        if let Some(value) = h.accidental {
            pitches.insert(pitch, value);
        }
        Event {
            x: h.x,
            y: h.y,
            row: i,
            lane: i,
            pitch: Some(pitch),
            start,
            duration,
            dotted,
            voice,
            alter: pitches
                .get(&pitch)
                .copied()
                .unwrap_or_else(|| alter(step(pitch), m.fifths)),
            explicit: h.accidental.is_some(),
            ..Default::default()
        }
    };
    let mut held: Vec<_> = row.whole_heads.iter().filter(|h| in_bar(h)).collect();
    let mut notes: Vec<_> = row.stemmed.iter().filter(|n| in_bar(&n.head)).collect();
    if !held.is_empty() && m.meter.0 != m.meter.1 {
        m.warnings.insert("whole note duration needs review");
    }
    let mut t = 0;
    while let Some(h) = held.first() {
        let count = held
            .iter()
            .take_while(|e| e.x - h.x < row.gap * 1.75)
            .count();
        for e in held.drain(..count) {
            m.events.push(event(*e, t, 32, false, 1));
        }
        t += 32;
    }
    let moving = if t == 0 { 1 } else { 2 };
    let mut independent = vec![];
    if i >= 4 {
        for pair in notes.windows(2) {
            if (pair[1].head.x - pair[0].head.x).abs() < 0.45 * row.gap
                && pair[0].up != pair[1].up
                && pair[0].beams != pair[1].beams
            {
                independent.push(if pair[0].beams < pair[1].beams {
                    pair[0]
                } else {
                    pair[1]
                });
            }
        }
        notes.retain(|n| !independent.iter().any(|other| std::ptr::eq(*other, *n)));
    }
    if t > 0 && t != m.length() {
        m.warnings.insert("check sustained part");
    }
    let mut cursor = 0;
    while let Some(n) = notes.first() {
        let count = notes
            .iter()
            .take_while(|e| {
                e.head.x - n.head.x < row.gap * 0.55
                    || (i >= 4
                        && n.open
                        && e.open
                        && e.up == n.up
                        && e.head.x - n.head.x < row.gap * 1.4
                        && notes.iter().any(|v| {
                            (v.head.x - n.head.x).abs() < row.gap * 0.5
                                && (v.head.step - e.head.step).abs() == 1
                        }))
            })
            .count();
        let chord = &notes[..count];
        let dots = chord.iter().filter(|e| e.dotted).count() * 2 > chord.len();
        let beams = chord.iter().map(|e| e.beams).max().unwrap_or(0);
        let dur = if n.open { 16 } else { 8 >> beams.min(3) };
        let duration = if dots { dur * 3 / 2 } else { dur };
        if chord.iter().any(|e| e.open != n.open || e.up != n.up) {
            m.warnings.insert("mixed chord or independent voices");
        }
        for n in notes.drain(..count) {
            m.events.push(event(n.head, cursor, duration, dots, moving));
        }
        cursor += duration;
    }
    for n in independent {
        let dur = if n.open { 16 } else { 8 >> n.beams };
        let start = m.events[from..]
            .iter()
            .find(|e| e.voice == moving && (e.x - n.head.x).abs() < row.gap * 0.5)
            .map_or(0, |e| e.start);
        m.events.push(event(
            n.head,
            start,
            if n.dotted { dur * 3 / 2 } else { dur },
            n.dotted,
            moving + 1,
        ));
        m.warnings.insert("check independent piano voice");
    }
    let mut rests: Vec<_> = row
        .rests
        .iter()
        .filter(|n| n.x > m.left + row.gap && n.x < m.right - row.gap)
        .collect();
    let rest_ticks = |r: &crate::heads::Rest| {
        if r.dotted {
            r.duration * 3 / 2
        } else {
            r.duration
        }
    };
    // A thick horizontal beam can mimic the block of a half rest.
    if cursor + rests.iter().map(|r| rest_ticks(r)).sum::<u32>() > m.length()
        && cursor
            + rests
                .iter()
                .filter(|r| r.duration != 16)
                .map(|r| rest_ticks(r))
                .sum::<u32>()
            == m.length()
    {
        rests.retain(|r| r.duration != 16);
    }
    let sum = rests.iter().map(|r| rest_ticks(r)).sum::<u32>();
    if t == 0
        && cursor > 0
        && (cursor + sum <= m.length()
            || (i < 4
                && cursor + sum > m.length()
                && (cursor + sum - m.length()).is_multiple_of(4)
                && (cursor + sum) * 2 <= m.length() * 3
                && !rests.iter().any(|r| r.duration == 16)))
    {
        for r in rests {
            let duration = rest_ticks(r);
            let mut start = 0;
            for n in m.events.iter_mut().filter(|e| e.row == i) {
                if n.x < r.x {
                    start = start.max(n.start + n.duration);
                } else {
                    n.start += duration;
                }
            }
            m.events.push(Event {
                row: i,
                lane: i,
                x: r.x,
                y: row.mid,
                voice: 1,
                start,
                duration,
                dotted: r.dotted,
                ..Default::default()
            });
        }
        cursor += sum;
    }
    if cursor > m.length()
        && i < 4
        && t == 0
        && triplets(&mut m.events[from..], cursor - m.meter.0 * 32 / m.meter.1)
    {
        cursor = m.length();
    }
    if cursor == 0 && t == 0 {
        m.warnings.insert("staff without recognized notes");
    } else if cursor != 0 && cursor != m.length() {
        m.warnings.insert("check rhythm or missing rests");
    }
}

fn triplets(notes: &mut [Event], over: u32) -> bool {
    if !over.is_multiple_of(4) || notes.len() > 64 || notes.iter().any(|n| n.voice != 1) {
        return false;
    }
    notes.sort_by_key(|n| n.start);
    if notes.windows(2).any(|p| p[0].start >= p[1].start) {
        return false;
    }
    let groups = (over / 4) as usize;
    if groups > notes.len() / 2 {
        return false;
    }
    let mut plans = vec![vec![None; groups + 1]; notes.len() + 1];
    plans[0][0] = Some((0i32, 0u64));
    for i in 0..notes.len() {
        for j in 0..=groups {
            let Some((score, mask)) = plans[i][j] else {
                continue;
            };
            let mut apply = |k: usize, g: usize, v: i32, b: u64| {
                let target = &mut plans[k][g];
                if target.is_none_or(|(best, _)| v > best) {
                    *target = Some((v, b));
                }
            };
            apply(i + 1, j, score, mask);
            if j == groups {
                continue;
            }
            for size in [2usize, 3] {
                let Some(slice) = notes.get(i..i + size) else {
                    continue;
                };
                if slice.iter().map(|n| n.duration).sum::<u32>() != 12
                    || slice
                        .iter()
                        .any(|n| n.dotted || !matches!(n.duration, 4 | 8))
                {
                    continue;
                }
                let mut confidence = if size == 3 { 35 } else { 1 };
                if notes[i]
                    .start
                    .saturating_sub(4 * j as u32)
                    .is_multiple_of(8)
                {
                    confidence += 5;
                }
                if size == 3 {
                    let a = slice[1].x - slice[0].x;
                    let b = slice[2].x - slice[1].x;
                    confidence -= ((a + b) * 0.5).round().clamp(0., 30.) as i32;
                    if (a - b).abs() < 0.25 * a {
                        confidence += 5;
                    }
                }
                apply(
                    i + size,
                    j + 1,
                    score + confidence,
                    mask | (((1u64 << size) - 1) << i),
                );
            }
        }
    }
    let Some((_, mask)) = plans[notes.len()][groups] else {
        return false;
    };
    for (i, n) in notes.iter_mut().enumerate() {
        n.triplet = mask & (1 << i) != 0;
    }
    true
}

fn scale_time(m: &mut Measure) {
    m.tick_scale = 3;
    let mut previous = BTreeMap::new();
    for n in &mut m.events {
        let shift = previous.entry((n.row, n.voice)).or_insert(0);
        n.start = n.start * 3 - *shift;
        if n.triplet {
            *shift += n.duration;
            n.duration *= 2;
        } else {
            n.duration *= 3;
        }
    }
}

// Align incomplete lanes to complete lanes without compressing a note or
// overlapping its successor. Represent unknown gaps with MusicXML forwards.
fn align_attacks(m: &mut Measure) {
    let mut lanes = BTreeMap::new();
    let length = m.length();
    for (idx, n) in m.events.iter().enumerate() {
        lanes
            .entry((n.row, n.voice))
            .or_insert_with(Vec::new)
            .push(idx);
    }
    let mut anchors = vec![];
    let mut pending = vec![];
    for ids in lanes.values_mut() {
        ids.sort_by_key(|&i| m.events[i].start);
        let last = &m.events[*ids.last().unwrap()];
        let used = last.start + last.duration;
        if used == length {
            for &idx in ids.iter() {
                let n = &m.events[idx];
                anchors.push((n.x, n.start));
            }
        } else if used < length && ids.iter().all(|&i| m.events[i].pitch.is_some()) {
            pending.push((ids, length - used));
        }
    }
    for (ids, space) in pending {
        let mut shift = 0;
        let mut prev = None;
        for &idx in ids.iter() {
            let n = &mut m.events[idx];
            let gap = m.rows[n.row].gap;
            if prev != Some(n.start) {
                let mut votes = BTreeMap::new();
                for &(x, t) in &anchors {
                    if (x - n.x).abs() < gap * 0.52 && t >= n.start + shift && t <= n.start + space
                    {
                        *votes.entry(t - n.start).or_insert(0) += 1;
                    }
                }
                if let Some((&best, _)) = votes.iter().max_by_key(|&(_, v)| v) {
                    shift = best;
                }
            }
            prev = Some(n.start);
            n.start += shift;
        }
    }
}
pub fn run(pages: &[Layout], meter: (u32, u32), initial: Option<i32>, out: &Path) -> Result<()> {
    let mut fifths = initial.unwrap_or_default();
    let mut current = meter;
    let mut measures = vec![];
    ensure!(
        meter.1 <= 32,
        "The standalone reader supports meters up to a 32nd-note unit"
    );
    for page in pages {
        ensure!(
            !page.systems.is_empty(),
            "Page {} has no systems",
            page.page
        );
        for (idx, s) in page.systems.iter().enumerate() {
            ensure!(
                s.last_staff + 1 - s.first_staff == 6 && !s.bar_ends.is_empty(),
                "Expected six staves and visible barlines on page {}, system {}",
                page.page,
                idx + 1
            );
            let rows = &page.staves[s.first_staff - 1..s.last_staff];
            let mut left = 0.;
            for (j, &x) in s.bar_ends.iter().enumerate() {
                if !measures.is_empty()
                    && let Some(&Some(time)) = s.meters.get(j)
                {
                    current = time;
                }
                if (initial.is_none() || !measures.is_empty())
                    && let Some(&Some(v)) = s.signatures.get(j)
                {
                    fifths = v;
                }
                let right = x as f64;
                let mut m = Measure {
                    tick_scale: 1,
                    page: page.page,
                    system: idx + 1,
                    meter: current,
                    fifths,
                    left,
                    right,
                    events: vec![],
                    warnings: Default::default(),
                    rows: rows
                        .iter()
                        .enumerate()
                        .map(|(i, r)| Staff {
                            left,
                            right,
                            mid: r.mid,
                            gap: r.gap,
                            part: i.min(4),
                            sub: if i == 5 { 2 } else { 1 },
                            clefs: vec![(
                                0.,
                                match i {
                                    2 => 'V',
                                    3 => '?',
                                    5 if !r.treble_clef => '?',
                                    _ => '&',
                                },
                            )],
                        })
                        .collect(),
                };
                for (i, row) in rows.iter().enumerate() {
                    lane(&mut m, row, i);
                }
                scale_time(&mut m);
                align_attacks(&mut m);
                measures.push(m);
                left = right;
            }
        }
    }
    let results: Vec<_> = measures
        .iter()
        .enumerate()
        .map(|(i, m)| json!({"measure":i+1,"page":m.page,"system":m.system,"meter":m.meter,"fifths":m.fifths,"warnings":m.warnings}))
        .collect();
    let notes = measures
        .iter()
        .flat_map(|m| &m.events)
        .filter(|n| n.pitch.is_some())
        .count();
    let summary = json!({"pages":pages.len(),"measures":measures.len(),"flagged_measures":measures.iter().filter(|m|!m.warnings.is_empty()).count(),"notes":notes});
    ensure!(
        measures.iter().any(|m| !m.events.is_empty()),
        "No notes detected"
    );
    let xml = crate::musicxml::export(&measures);
    roxmltree::Document::parse(&xml)?;
    let report = json!({"engine":"native scan","status":"experimental","summary":summary,"measures":results,"meter":meter,"initial_fifths":initial});
    fs::write(
        out.with_extension("json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    fs::write(out, xml)?;
    println!("{} {summary} (experimental)", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn select_close_group_and_preserve_other_eighths() {
        let mut notes: Vec<_> = [10., 30., 50., 86., 120.]
            .into_iter()
            .enumerate()
            .map(|(idx, x)| Event {
                x,
                voice: 1,
                start: idx as u32 * 4,
                duration: 4,
                ..Default::default()
            })
            .collect();
        assert!(triplets(&mut notes, 4));
        assert!(notes[..3].iter().all(|n| n.triplet));
        assert!(notes[3..].iter().all(|n| !n.triplet));
        assert!(!triplets(&mut notes, 2));
    }
}
