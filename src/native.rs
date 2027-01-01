//! Standalone experimental reader for regular four- or six-staff choir systems.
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
    if i < 4
        && t == 0
        && cursor > m.length()
        && m.events[from..].iter().filter(|n| n.dotted).count() == 1
    {
        let excess = cursor - m.length();
        if let Some(e) = m.events[from..]
            .iter_mut()
            .find(|e| e.dotted && e.duration == excess * 3 && e.duration <= 6)
        {
            let at = e.start;
            e.dotted = false;
            e.duration -= excess;
            for n in &mut m.events[from..] {
                if n.start > at {
                    n.start -= excess;
                }
            }
            m.warnings.insert("check isolated dot");
            cursor -= excess;
        }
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

// In compound time, an accompaniment often marks every subdivision.
// Use the actual printed columns, not a constant pixel width per beat.
// Skip sparse or irregular bars and leave complete rhythms intact.
fn compound_columns(m: &mut Measure, rows: &[Row]) {
    let (beats, unit) = m.meter;
    if unit != 8 || !beats.is_multiple_of(3) || beats < 6 || m.events.iter().any(|e| e.triplet) {
        return;
    }
    let gap = rows[0].gap;
    let mut xs: Vec<_> = rows
        .iter()
        .flat_map(|row| {
            row.stemmed
                .iter()
                .map(|n| n.head.x)
                .chain(row.rests.iter().map(|r| r.x))
        })
        .filter(|&x| x > m.left + 0.6 * gap && x < m.right - 0.6 * gap)
        .collect();
    xs.sort_by(f64::total_cmp);
    let mut cols = Vec::new();
    let mut points = xs.as_slice();
    while let Some(&x) = points.first() {
        let n = points.iter().take_while(|&&v| v - x < 1.34 * gap).count();
        cols.push(points[n / 2]);
        points = &points[n..];
    }
    if cols.len() != beats as usize {
        return;
    }
    let mean = (cols[cols.len() - 1] - cols[0]) / (beats - 1) as f64;
    if cols
        .windows(2)
        .any(|p| !(0.54 * mean..1.85 * mean).contains(&(p[1] - p[0])))
    {
        return;
    }
    for row in 0..m.rows.len() {
        let mut ids: Vec<_> = m
            .events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.row == row)
            .map(|(i, _)| i)
            .collect();
        if ids.is_empty()
            || ids
                .iter()
                .any(|&i| m.events[i].voice != 1 || m.events[i].duration >= 32)
        {
            continue;
        }
        ids.sort_by_key(|&i| m.events[i].start);
        let last = &m.events[*ids.last().unwrap()];
        if last.start + last.duration == m.length() {
            continue;
        }
        let Some(ticks) = ids
            .iter()
            .map(|&i| {
                let x = m.events[i].x;
                cols.iter()
                    .position(|&u| (u - x).abs() < gap * 1.35)
                    .map(|k| k as u32 * 4)
            })
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if ids.windows(2).zip(ticks.windows(2)).any(|(p, t)| {
            t[0] > t[1] || (t[0] == t[1]) != (m.events[p[0]].start == m.events[p[1]].start)
        }) {
            continue;
        }
        let end = m.length();
        for (k, &i) in ids.iter().enumerate() {
            let n = &mut m.events[i];
            n.start = ticks[k];
            let next = ticks[k + 1..]
                .iter()
                .find(|&&t| t > n.start)
                .copied()
                .unwrap_or(end);
            let span = next - n.start;
            if span < n.duration
                || (span == 4 && n.duration == 2)
                || (span == 12 && n.duration == 8 && n.start.is_multiple_of(12))
            {
                if matches!(span, 4 | 8 | 12 | 16 | 24) {
                    n.duration = span;
                    n.dotted = matches!(span, 12 | 24);
                } else if span < n.duration {
                    n.duration = 16.min(span.next_power_of_two() / 2);
                    n.dotted = false;
                }
            }
        }
        m.warnings.insert("check alignment to accompaniment");
    }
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
// A printed SA or TB staff may change between chords and independently
// stemmed lines from one measure to the next. Split before fitting rhythms.
fn separate(m: &mut Measure, source: &Row) -> [Row; 2] {
    let gap = source.gap;
    let inside = |x: f64| x > m.left + 0.55 * gap && x < m.right - 0.55 * gap;
    let mut upper = source.clone();
    upper.stemmed.retain(|n| inside(n.head.x));
    upper.whole_heads.retain(|n| inside(n.x));
    upper.rests.retain(|n| inside(n.x));
    let mut lower = upper.clone();
    let up = upper.stemmed.iter().filter(|n| n.up).count();
    let down = upper.stemmed.len() - up;
    if !upper.whole_heads.is_empty() {
        if upper.whole_heads.len() >= 2 {
            upper.whole_heads.sort_by_key(|n| std::cmp::Reverse(n.step));
            lower.whole_heads = upper.whole_heads.split_off(1);
        } else if up + down > 0 {
            if up > down {
                upper.whole_heads.clear()
            } else {
                lower.whole_heads.clear()
            }
        } else {
            m.warnings.insert("assumed vocal unison");
        }
    }
    if (up > 0
        && down > 0
        && !upper
            .stemmed
            .windows(2)
            .any(|p| p[1].head.x - p[0].head.x < 0.55 * gap && p[0].up == p[1].up))
        || (up + down > 0 && source.whole_heads.iter().any(|n| inside(n.x)))
    {
        upper.stemmed.retain(|n| n.up || n.both_stems);
        lower.stemmed.retain(|n| !n.up || n.both_stems);
        m.warnings.insert("check independently stemmed voices");
    } else {
        let notes = std::mem::take(&mut upper.stemmed);
        lower.stemmed.clear();
        let mut group = notes.as_slice();
        while let Some(first) = group.first() {
            let count = group
                .iter()
                .take_while(|n| n.head.x - first.head.x < 0.6 * gap)
                .count();
            let chord = &group[..count];
            if count == 1 {
                m.warnings.insert("assumed vocal unison");
            }
            if count > 2 {
                m.warnings.insert("more than two vocal pitches");
            }
            upper
                .stemmed
                .push(*chord.iter().max_by_key(|n| n.head.step).unwrap());
            lower
                .stemmed
                .push(*chord.iter().min_by_key(|n| n.head.step).unwrap());
            group = &group[count..];
        }
    }
    [upper, lower]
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
                matches!(s.last_staff + 1 - s.first_staff, 4 | 6) && !s.bar_ends.is_empty(),
                "Expected four or six staves and visible barlines on page {}, system {}",
                page.page,
                idx + 1
            );
            let rows = &page.staves[s.first_staff - 1..s.last_staff];
            let condensed = rows.len() == 4;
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
                    rows: (0..6)
                        .map(|i| {
                            (
                                i,
                                &rows[if !condensed {
                                    i
                                } else if i < 4 {
                                    i / 2
                                } else {
                                    i - 2
                                }],
                            )
                        })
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
                                    2 if condensed => '?',
                                    2 => 'V',
                                    3 => '?',
                                    5 if !r.treble_clef => '?',
                                    _ => '&',
                                },
                            )],
                        })
                        .collect(),
                };
                if condensed {
                    for (i, row) in rows[..2].iter().enumerate() {
                        let [upper, lower] = separate(&mut m, row);
                        lane(&mut m, &upper, i * 2);
                        lane(&mut m, &lower, i * 2 + 1);
                    }
                    lane(&mut m, &rows[2], 4);
                    lane(&mut m, &rows[3], 5);
                } else {
                    for (i, row) in rows.iter().enumerate() {
                        lane(&mut m, row, i);
                    }
                }
                compound_columns(&mut m, rows);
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
