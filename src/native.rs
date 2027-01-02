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
    let staff = &m.rows[i];
    if i < 4
        && m.meter == (12, 8)
        && let Some(mut line) =
            crate::spoken::read(row, m.left, m.right, staff.pitch(m.left, row.mid))
    {
        for e in &mut line {
            e.row = i;
            e.lane = i;
        }
        m.events.extend(line);
        m.warnings.insert("check spoken rhythm and solo assignment");
        return;
    }
    let mut event = |h: Head, start, duration, dotted, voice| {
        let pitch = staff.pitch(h.x, row.mid) + h.step;
        if let Some(value) = h.accidental {
            pitches.insert(pitch, value);
        }
        Event {
            symbol: if h.diamond { '◇' } else { ' ' },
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
    if notes.is_empty()
        && held.is_empty()
        && !row
            .crosses
            .iter()
            .any(|n| n.x > m.left && n.x < m.right && (m.left > 0. || n.x > 0.65 * m.right))
        && let Some(&x) = row.measure_rests.iter().find(|&&x| {
            let ratio = (x - m.left) / (m.right - m.left);
            (0.30..=0.90).contains(&ratio) && x < m.right - 1.4 * row.gap
        })
    {
        m.events.push(Event {
            symbol: '!',
            x,
            y: row.mid,
            row: i,
            lane: i,
            voice: 1,
            duration: m.length(),
            ..Default::default()
        });
        return;
    }
    let dotted_whole = m.length() == 48 && held.iter().any(|h| h.whole_dot);
    if !held.is_empty() && m.meter.0 != m.meter.1 && !dotted_whole {
        m.warnings.insert("whole note duration needs review");
    }
    let mut t = 0;
    while let Some(h) = held.first() {
        let count = held
            .iter()
            .take_while(|e| e.x - h.x < row.gap * 1.75)
            .count();
        for e in held.drain(..count) {
            m.events.push(event(
                *e,
                t,
                if dotted_whole { 48 } else { 32 },
                dotted_whole,
                1,
            ));
        }
        t += if dotted_whole { 48 } else { 32 };
    }
    // A sustained half-note chord in compound duple time can share
    // its staff with a moving line. Treat the first cluster separately
    // when a dot and a second attack both supply evidence.
    if i >= 4
        && t == 0
        && m.length() == 24
        && let Some(first) = notes.first().filter(|n| n.open)
    {
        let count = notes
            .iter()
            .take_while(|n| n.open && n.head.x - first.head.x < row.gap * 1.4)
            .count();
        if count < notes.len()
            && notes[..count].iter().any(|n| n.dotted)
            && notes[count..].iter().any(|n| !n.open)
        {
            for h in notes.drain(..count) {
                m.events.push(event(h.head, 0, 24, true, 1));
            }
            t = 24;
            m.warnings.insert("check sustained piano chord");
        }
    }
    // Split a dotted held chord with its own stem from the initial
    // attack of a faster line, including chords spanning several heads.
    if i >= 4
        && t == 0
        && m.length() == 24
        && let Some(first) = notes.first()
    {
        let x = first.head.x;
        let simultaneous = notes
            .iter()
            .take_while(|e| e.head.x - x < row.gap * 0.55)
            .count();
        let start = &notes[..simultaneous];
        let long = |n: &&crate::heads::Stemmed| n.dotted && !n.open && n.beams == 0;
        if start.iter().any(long)
            && start.iter().any(|n| !long(n))
            && start
                .iter()
                .all(|n| (n.up == first.up) == (long(n) == long(first)))
            && notes
                .get(simultaneous)
                .is_some_and(|n| n.head.x - x > row.gap * 1.45)
        {
            notes.retain(|n| {
                if n.head.x - x < row.gap * 0.55 && long(n) {
                    m.events.push(event(n.head, 0, 12, true, 1));
                    return false;
                }
                true
            });
            t = 12;
        }
    }
    if i >= 4
        && t == 0
        && m.meter.1 == 4
        && m.meter.0 >= 3
        && let Some(positions) = quarter_pulse(&notes, m.meter.0, row.gap)
    {
        for (n, (start, voice)) in notes.iter().zip(positions) {
            m.events.push(event(
                n.head,
                start,
                if voice == 1 { 8 } else { 4 },
                false,
                voice,
            ));
        }
        m.warnings.insert("check independent piano voice");
        return;
    }
    let moving = if t == 0 { 1 } else { 2 };
    let mut independent: Vec<&crate::heads::Stemmed> = vec![];
    if i >= 4 {
        for pair in notes.windows(2) {
            if (pair[1].head.x - pair[0].head.x).abs() < 0.45 * row.gap
                && pair[0].up != pair[1].up
                && pair[0].beams != pair[1].beams
            {
                let sustained = if pair[0].beams < pair[1].beams {
                    pair[0]
                } else {
                    pair[1]
                };
                if !independent.iter().any(|&n| std::ptr::eq(n, sustained)) {
                    independent.push(sustained);
                }
            }
        }
        // Keep every head on a shared sustained stem together.
        for &n in &notes {
            if independent.iter().any(|a| {
                a.up == n.up
                    && a.beams == n.beams
                    && a.open == n.open
                    && (a.head.x - n.head.x).abs() < 0.45 * row.gap
            }) && !independent.iter().any(|a| std::ptr::eq(*a, n))
            {
                independent.push(n);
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
                        && n.open == e.open
                        && e.head.x - n.head.x < row.gap * 1.4
                        && notes
                            .iter()
                            .take_while(|v| v.head.x - n.head.x < row.gap * 1.4)
                            .any(|v| {
                                (v.head.step - e.head.step).abs() == 1
                                    || (v.head.step - n.head.step).abs() == 1
                            }))
            })
            .count();
        let chord = &notes[..count];
        let dots = chord.iter().filter(|e| e.dotted).count() * 2 > chord.len()
            || (i >= 4
                && (m.meter.1 == 8 || notes.get(count).is_some_and(|v| v.beams == 2))
                && chord.len() >= 2
                && chord
                    .iter()
                    .any(|e| e.dotted && e.head.x - n.head.x > row.gap * 0.8))
            || (i >= 4
                && n.open
                && cursor == 0
                && m.length() == 24
                && count == notes.len()
                && chord.iter().any(|e| e.dotted));
        // A displaced second can mistake ledger lines for three beams.
        // Trust the shared stem if at least two aligned heads agree.
        let beams = if i >= 4
            && count >= 3
            && n.beams == 3
            && chord[1].beams < 3
            && chord[1].head.x - n.head.x > row.gap * 0.8
            && chord[1..]
                .iter()
                .all(|e| e.head.x - chord[1].head.x < row.gap * 0.55 && e.beams == chord[1].beams)
        {
            chord[1].beams
        } else if i >= 4
            && count >= 3
            && n.beams < 3
            && chord[..count - 1]
                .iter()
                .all(|e| e.head.x - n.head.x < row.gap * 0.55 && e.beams == n.beams)
            && chord[count - 1].head.x - n.head.x > row.gap * 0.8
            && chord[count - 1].beams == 3
        {
            n.beams
        } else {
            chord.iter().map(|e| e.beams).max().unwrap_or(0)
        };
        let dur = if n.open { 16 } else { 8 >> beams.min(3) };
        let dots = dots && dur > 1;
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
    if (t == 0 || (t == 24 && i >= 4))
        && cursor > 0
        && (cursor + sum <= m.length()
            || (i < 4
                && cursor + sum > m.length()
                && cursor + sum <= m.length() + 4
                && m.events[from..]
                    .iter()
                    .filter(|e| e.dotted && e.duration == 3 * (cursor + sum - m.length()))
                    .count()
                    == 1)
            || (i < 4
                && cursor + sum > m.length()
                && (cursor + sum - m.length()).is_multiple_of(4)
                && (cursor + sum) * 2 <= m.length() * 3
                && !rests.iter().any(|r| r.duration == 16)))
    {
        for r in rests {
            let duration = rest_ticks(r);
            let mut start = 0;
            for n in m
                .events
                .iter_mut()
                .filter(|e| e.row == i && e.voice >= moving)
            {
                if n.x < r.x {
                    if n.voice == moving {
                        start = start.max(n.start + n.duration);
                    }
                } else {
                    n.start += duration;
                }
            }
            m.events.push(Event {
                row: i,
                lane: i,
                x: r.x,
                y: row.mid,
                voice: moving,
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
        && m.events[from..]
            .iter()
            .filter(|n| n.dotted && n.duration == 3 * (cursor - m.length()))
            .count()
            == 1
    {
        let excess = cursor - m.length();
        if let Some(e) = m.events[from..]
            .iter_mut()
            .find(|e| e.dotted && e.duration == excess * 3 && e.duration <= 12)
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
    // A single cross at the end of a dotted-eighth beam can be missed
    // between two conventional heads. Require a sixteenth-sized gap.
    if i < 4 && t == 0 && cursor + 2 == m.length() {
        let mut candidates = row
            .crosses
            .iter()
            .filter(|c| c.x > m.left + row.gap && c.x < m.right - row.gap);
        if let Some(c) = candidates.next()
            && candidates.next().is_none()
            && let Some((index, pair)) = m.events[from..].windows(2).enumerate().find(|(_, p)| {
                p[0].pitch.is_some()
                    && p[1].pitch.is_some()
                    && p[0].dotted
                    && p[0].duration == 6
                    && c.x > p[0].x + 1.3 * row.gap
                    && c.x < p[1].x - row.gap
            })
        {
            let start = pair[1].start;
            let pitch = staff.pitch(c.x, row.mid) + c.step;
            let alter = m.events[from..]
                .iter()
                .rev()
                .find(|e| e.start < start && e.pitch == Some(pitch))
                .map_or_else(|| alter(step(pitch), m.fifths), |e| e.alter);
            for e in &mut m.events[from..] {
                if e.start >= start {
                    e.start += 2;
                }
            }
            m.events.insert(
                from + index + 1,
                Event {
                    x: c.x,
                    y: row.mid,
                    row: i,
                    lane: i,
                    pitch: Some(pitch),
                    symbol: '¿',
                    start,
                    duration: 2,
                    alter,
                    voice: moving,
                    ..Default::default()
                },
            );
            m.warnings.insert("check isolated cross notehead");
            cursor += 2;
        }
    }
    if cursor > m.length()
        && i < 4
        && t == 0
        && triplets(
            &mut m.events[from..],
            cursor - m.meter.0 * 32 / m.meter.1,
            &row.stemmed,
        )
    {
        cursor = m.length();
    }
    if cursor == 0 && t == 0 {
        m.warnings.insert("staff without recognized notes");
    } else if cursor != 0 && cursor != m.length() {
        m.warnings.insert("check rhythm or missing rests");
    }
}

// A complete quarter-note ostinato can carry an independent offbeat line.
// Require the other stem direction to fall on the same eighth-note grid.
fn quarter_pulse(
    notes: &[&crate::heads::Stemmed],
    beats: u32,
    gap: f64,
) -> Option<Vec<(u32, usize)>> {
    let anchor = notes.iter().find(|n| n.beams == 0)?;
    if notes
        .iter()
        .any(|n| n.open || n.dotted || n.beams != u32::from(n.up != anchor.up))
    {
        return None;
    }
    let mut pulse = vec![];
    for n in notes.iter().filter(|n| n.up == anchor.up) {
        if pulse
            .last()
            .is_none_or(|x: &f64| n.head.x - *x > 0.55 * gap)
        {
            pulse.push(n.head.x);
        }
    }
    if pulse.len() != beats as usize || pulse.len() < 2 {
        return None;
    }
    let mut offbeat = false;
    let mut result = vec![];
    for n in notes {
        let x = n.head.x;
        let idx = pulse
            .partition_point(|v| *v <= x + 0.55 * gap)
            .checked_sub(1)?;
        let half = x - pulse[idx] > 0.55 * gap;
        if half {
            let width = pulse
                .get(idx + 1)
                .map_or_else(|| pulse[idx] - pulse[idx - 1], |next| next - pulse[idx]);
            if width < 3. * gap || ((x - pulse[idx]) / width - 0.5).abs() > 0.16 {
                return None;
            }
            offbeat = true;
        }
        result.push((
            8 * idx as u32 + 4 * u32::from(half),
            if n.up == anchor.up { 1 } else { 2 },
        ));
    }
    offbeat.then_some(result)
}

fn triplets(notes: &mut [Event], over: u32, heads: &[crate::heads::Stemmed]) -> bool {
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
            let piano = notes[i].lane >= 4;
            if j == groups || (piano && !(notes[i].start + 4 * j as u32).is_multiple_of(8)) {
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
                    if slice[..2]
                        .iter()
                        .all(|e| heads.iter().any(|h| h.head.x == e.x && h.joins_next))
                    {
                        confidence += 14;
                    }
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
            row.stemmed.iter().map(|n| n.head.x).chain(
                row.rests
                    .iter()
                    .filter(|r| {
                        r.duration != 16
                            || !row
                                .stemmed
                                .iter()
                                .any(|n| n.beams > 0 && (n.head.x - r.x).abs() < 1.45 * gap)
                    })
                    .map(|r| r.x),
            )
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
        // A misread flag can make an otherwise complete set of printed
        // rests exceed the meter. Restore only rests on unoccupied columns.
        let source = &rows[if rows.len() == 2 {
            row - 4
        } else if rows.len() == 4 {
            if row < 4 { row / 2 } else { row - 2 }
        } else {
            row
        }];
        for r in &source.rests {
            if r.dotted || !matches!(r.duration, 4 | 8) {
                continue;
            }
            let Some(k) = cols.iter().position(|&u| (u - r.x).abs() < gap * 0.7) else {
                continue;
            };
            let start = k as u32 * 4;
            if start + r.duration <= end
                && !m.events.iter().any(|a| {
                    a.lane == row && a.start < start + r.duration && a.start + a.duration > start
                })
            {
                m.events.push(Event {
                    row,
                    lane: row,
                    x: r.x,
                    y: source.mid,
                    voice: 1,
                    start,
                    duration: r.duration,
                    ..Default::default()
                });
            }
        }
        m.warnings.insert("check alignment to accompaniment");
    }
}

// A sustained dotted chord and a moving line often alternate visually
// on the same staff. Require both spacing and metrical evidence before
// assigning a new voice, keeping all notes in each chord together.
fn overlapping_piano(m: &mut Measure) {
    if m.meter != (6, 8) {
        return;
    }
    for row in 4..m.rows.len() {
        let ids: Vec<_> = m
            .events
            .iter()
            .enumerate()
            .filter(|(_, n)| n.row == row)
            .map(|(i, _)| i)
            .collect();
        if ids
            .iter()
            .any(|&i| m.events[i].voice != 1 || m.events[i].pitch.is_none())
            || ids
                .iter()
                .all(|&i| m.events[i].start + m.events[i].duration <= 24)
        {
            continue;
        }
        let Some(&first) = ids.first() else {
            continue;
        };
        let x0 = m.events[first].x;
        let width = m.right - x0;
        if width < 14. * m.rows[row].gap {
            continue;
        }
        let mut groups: Vec<Vec<usize>> = vec![];
        for i in ids {
            if let Some(g) = groups.last_mut()
                && m.events[g[0]].start == m.events[i].start
            {
                g.push(i);
            } else {
                groups.push(vec![i]);
            }
        }
        let mut positions = vec![];
        let mut previous = [0; 2];
        for g in &groups {
            let n = &m.events[g[0]];
            let estimate = (n.x - x0) * 24. / width;
            let t = 2 * (estimate / 2.).round() as u32;
            let voice = usize::from(n.duration == 12 && g.len() >= 2 && t.is_multiple_of(12));
            if (estimate - t as f64).abs() > 0.95 || t < previous[voice] || t + n.duration > 24 {
                break;
            }
            positions.push((t, voice + 1));
            previous[voice] = t + n.duration;
        }
        if positions.len() == groups.len()
            && previous.contains(&24)
            && previous[1] > 0
            && previous[0] > 0
        {
            for (group, (t, v)) in groups.iter().zip(positions) {
                for &i in group {
                    m.events[i].start = t;
                    m.events[i].voice = v;
                }
            }
            m.warnings
                .insert("check sustained chord against moving piano line");
        }
    }
}

// A self-contained optical reading for a damaged single-staff part.
// Keep the same duration and tuplet decisions as standalone export.
pub(crate) fn vocal_events(
    row: &Row,
    bounds: (usize, usize),
    center: i32,
    meter: (u32, u32),
    fifths: i32,
) -> Option<Vec<Event>> {
    let clef = match center {
        34 => '&',
        27 => 'V',
        22 => '?',
        _ => return None,
    };
    let (left, right) = (bounds.0 as f64, bounds.1 as f64);
    let mut m = Measure {
        left,
        right,
        system: 0,
        page: 0,
        tick_scale: 1,
        meter,
        fifths,
        rows: vec![Staff {
            mid: row.mid,
            gap: row.gap,
            left,
            right,
            part: 0,
            sub: 1,
            clefs: vec![(0., clef)],
        }],
        events: vec![],
        warnings: Default::default(),
    };
    lane(&mut m, row, 0);
    scale_time(&mut m);
    m.events.sort_by_key(|e| e.start);
    let mut t = 0;
    for n in &m.events {
        if n.start != t || n.voice != 1 {
            return None;
        }
        t += n.duration;
    }
    (t == m.length()).then_some(m.events)
}

// A beam can connect right-staff heads to the left-hand line. Keep
// their written staff and move only the timing to the other hand.
fn cross_staff(m: &mut Measure, upper: &Row) {
    let length = m.length();
    let end = |staff| {
        m.events
            .iter()
            .filter(|e| e.row == staff)
            .map(|e| e.start + e.duration)
            .max()
            .unwrap_or(0)
    };
    let (top, bottom) = (end(4), end(5));
    if top <= length
        || bottom >= length
        || top - length != length - bottom
        || m.events
            .iter()
            .any(|e| e.row >= 4 && (e.voice != 1 || e.triplet))
    {
        return;
    }
    let gap = length - bottom;
    let Some(head) = upper.stemmed.iter().find(|n| {
        !n.up
            && n.stem_height > 9.
            && n.head.x > m.left
            && n.head.x < m.right
            && m.events
                .iter()
                .any(|e| e.row == 4 && e.x == n.head.x && e.duration == gap)
    }) else {
        return;
    };
    let Some(group) = m.events.iter().find(|e| e.row == 4 && e.x == head.head.x) else {
        return;
    };
    let start = group.start;
    let x = group.x;
    if m.events
        .iter()
        .filter(|e| e.row == 5 && e.x < x)
        .map(|e| e.start + e.duration)
        .max()
        .unwrap_or(0)
        != start
        || m.events
            .iter()
            .any(|e| e.row == 5 && (e.x - x).abs() < upper.gap * 0.6)
    {
        return;
    }
    for e in &mut m.events {
        if e.row == 4 && e.start == start {
            e.lane = 5;
        } else if e.row == 4 && e.start > start {
            e.start -= gap;
        } else if e.row == 5 && e.start >= start {
            e.start += gap;
        }
    }
    m.warnings.insert("check cross-staff beaming");
}

// Recheck the last beat after moving a cross-staff chord. A printed
// eighth rest followed by two evenly spaced attacks can fill a triplet.
fn final_triplet(m: &mut Measure, upper: &Row) {
    if !m.events.iter().any(|n| n.lane == 5 && n.row == 4) || m.length() < 24 {
        return;
    }
    let begin = m.length() - 24;
    let mut first = f64::INFINITY;
    let mut last = f64::INFINITY;
    let mut prior = m.left;
    for n in m.events.iter().filter(|n| n.lane == 4) {
        if n.start < begin {
            prior = prior.max(n.x);
            continue;
        }
        if n.duration != 12 || n.pitch.is_none() || n.triplet {
            return;
        }
        if n.start == begin {
            first = first.min(n.x);
        } else if n.start == begin + 12 {
            last = last.min(n.x);
        } else {
            return;
        }
    }
    if !first.is_finite() || !last.is_finite() || last - first < 1.5 * upper.gap {
        return;
    }
    let Some(rest) = upper.rests.iter().find(|r| {
        r.x > prior + upper.gap
            && r.x < first - upper.gap
            && r.duration == 4
            && !r.dotted
            && ((first - r.x) / (last - first) - 1.).abs() < 0.3
    }) else {
        return;
    };
    for n in m
        .events
        .iter_mut()
        .filter(|n| n.lane == 4 && n.start >= begin)
    {
        n.duration = 8;
        n.start = begin + if n.start == begin { 8 } else { 16 };
        n.triplet = true;
    }
    m.events.push(Event {
        lane: 4,
        row: 4,
        voice: 1,
        x: rest.x,
        y: upper.mid,
        start: begin,
        duration: 8,
        triplet: true,
        ..Default::default()
    });
    m.warnings.insert("check triplet after cross-staff chord");
}

// Fit a single piano voice in quarter-based meters. Each simultaneous
// chord counts as one onset. A triplet may include an eighth rest, even
// when only the parallel staff retained the printed rest.
fn piano_triplets(m: &mut Measure, rows: &[Row]) {
    if m.meter.1 != 4 || m.tick_scale != 3 {
        return;
    }
    let end = m.length();
    for lane in 4..=5 {
        let row = &rows[rows.len() + lane - 6];
        let other = &rows[rows.len() + 3 - lane];
        let mut ids: Vec<_> = m
            .events
            .iter()
            .enumerate()
            .filter(|(_, n)| n.lane == lane && n.voice == 1)
            .map(|(i, _)| i)
            .collect();
        ids.sort_by_key(|&i| m.events[i].start);
        if ids.len() < 3
            || ids
                .iter()
                .any(|&i| m.events[i].row != lane || m.events[i].triplet)
        {
            continue;
        }
        let mut attacks = Vec::<Event>::new();
        let mut original = vec![];
        for &i in &ids {
            let n = &m.events[i];
            if original.last() == Some(&n.start) {
                continue;
            }
            original.push(n.start);
            let mut a = n.clone();
            a.start /= 3;
            a.duration /= 3;
            attacks.push(a);
        }
        let actual = attacks.iter().map(|e| e.duration).sum::<u32>();
        if actual > end / 2 {
            continue;
        }
        let mut extra = vec![];
        for r in row.rests.iter().chain(&other.rests) {
            if r.duration != 4
                || r.x <= m.left + row.gap
                || r.x >= m.right - row.gap
                || attacks.iter().any(|e| (e.x - r.x).abs() < row.gap)
                || extra.iter().any(|e: &Event| (e.x - r.x).abs() < row.gap)
            {
                continue;
            }
            let local = row.rests.iter().any(|v| std::ptr::eq(r, v));
            let pickup = local
                && attacks.iter().find(|a| a.x > r.x).is_some_and(|a| {
                    if r.dotted {
                        a.duration == 2
                    } else {
                        a.duration == 4
                    }
                });
            if !pickup
                && (r.dotted
                    || !attacks.windows(2).any(|pair| {
                        let (before, after) = (&pair[0], &pair[1]);
                        let (l, h) = (r.x - before.x, after.x - r.x);
                        l > row.gap
                            && h > row.gap
                            && l.max(h) < 4.5 * row.gap
                            && (l - h).abs() < l.min(h) * 0.6
                            && before.duration == 4
                            && after.duration == 4
                    }))
            {
                continue;
            }
            extra.push(Event {
                x: r.x,
                y: row.mid,
                row: lane,
                lane,
                voice: 1,
                duration: if r.dotted { 6 } else { 4 },
                dotted: r.dotted,
                ..Default::default()
            });
        }
        let extend = actual + extra.iter().map(|a| a.duration).sum::<u32>() <= end / 2;
        if extend {
            attacks.extend(extra);
        }
        attacks.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut t = 0;
        for a in &mut attacks {
            a.start = t;
            t += a.duration;
        }
        if t <= end / 3
            || !triplets(&mut attacks, t - end / 3, &row.stemmed)
            || !(attacks.windows(3).any(|group| {
                group.iter().all(|a| a.triplet && a.duration == 4)
                    && group[..2].iter().any(|a| {
                        row.stemmed
                            .iter()
                            .any(|h| h.joins_next && (h.head.x - a.x).abs() < row.gap * 0.55)
                    })
            }) || attacks.windows(4).any(|g| {
                g[0].dotted
                    && g[0].duration == 6
                    && g[1].duration == 2
                    && g[2].triplet
                    && g[3].triplet
                    && g[2].duration == 4
                    && g[3].duration == 8
                    && g[3].x - g[2].x < 4. * row.gap
            }))
        {
            continue;
        }
        // Compress only complete groups that begin on a beat. Avoid
        // altering straight runs with just one misread short note.
        let mut at = 0u32;
        let mut left = 0;
        let mut valid = true;
        let mut source = 0;
        let mut positions = BTreeMap::new();
        let mut added = vec![];
        for a in &mut attacks {
            if a.triplet && left == 0 {
                if !at.is_multiple_of(24) {
                    valid = false;
                    break;
                }
                left = 12;
            }
            if (left > 0) != a.triplet || (left > 0 && left < a.duration) {
                valid = false;
                break;
            }
            if a.triplet {
                left -= a.duration;
            }
            a.start = at;
            a.duration *= if a.triplet { 2 } else { 3 };
            at += a.duration;
            if let Some(&o) = original.get(source)
                && ids
                    .iter()
                    .any(|&i| m.events[i].start == o && m.events[i].x == a.x)
            {
                positions.insert(o, (a.start, a.duration, a.triplet));
                source += 1;
            } else if a.pitch.is_none() && (a.triplet || a.dotted) {
                added.push(a.clone());
            } else {
                valid = false;
                break;
            }
        }
        if !valid || left != 0 || at != end || source != original.len() {
            continue;
        }
        if ids.iter().any(|&i| {
            let e = &m.events[i];
            positions
                .get(&e.start)
                .is_none_or(|v| v.2 && e.duration / 3 * 2 != v.1 || !v.2 && e.duration != v.1)
        }) {
            continue;
        }
        // A sustained note on the opposite stem still starts with the
        // same printed chord after inserting a pickup rest.
        for e in m
            .events
            .iter_mut()
            .filter(|n| n.lane == lane && n.voice > 1)
        {
            if let Some(&(start, _, _)) = positions.get(&e.start)
                && row
                    .stemmed
                    .iter()
                    .any(|h| (h.head.x - e.x).abs() < row.gap * 0.55)
                && attacks
                    .iter()
                    .any(|a| a.start == start && (a.x - e.x).abs() < row.gap * 0.55)
            {
                e.start = start;
            }
        }
        for i in ids {
            let e = &mut m.events[i];
            (e.start, e.duration, e.triplet) = positions[&e.start];
        }
        m.events.extend(added);
        m.warnings.insert("check piano triplets");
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
            .entry((n.lane, n.voice))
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
        let first = &m.events[ids[0]];
        // A run starting after a sustained chord often lacks its initial
        // rest. Inherit the next confirmed offset for a short pickup.
        if first.row >= 4
            && first.voice > 1
            && first.duration <= 6
            && m.meter.1 == 8
            && anchors
                .iter()
                .any(|&(x, t)| t == 0 && x + 2. * m.rows[first.row].gap < first.x)
            && let Some(next) = ids
                .iter()
                .map(|&i| &m.events[i])
                .find(|n| n.start > first.start)
            && next.x - first.x < 3.6 * m.rows[first.row].gap
            && anchors.iter().any(|&(x, t)| {
                (x - next.x).abs() < 0.55 * m.rows[first.row].gap && t == next.start + space
            })
        {
            shift = space;
        }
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
    // A beam passing along the middle line can resemble a half rest.
    // An actual rest cannot begin inside the first beamed notehead.
    upper.rests.retain(|r| {
        r.duration != 16
            || !upper.stemmed.windows(2).any(|p| {
                p[0].beams > 0
                    && p[1].beams > 0
                    && p[0].up == p[1].up
                    && r.x > p[0].head.x
                    && r.x - p[0].head.x < 1.45 * gap
                    && p[1].head.x > r.x + gap
            })
    });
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
    // A single line changes stem direction at the middle line. Only
    // infer unison when the pitches explain every change, the attacks
    // are clearly separated and there are no double stems.
    let melodic = up > 0
        && down > 0
        && upper.stemmed.len() >= 3
        && upper.whole_heads.is_empty()
        && upper
            .stemmed
            .iter()
            .all(|n| !n.both_stems && n.up == (n.head.step < 0))
        && upper
            .stemmed
            .windows(2)
            .all(|p| p[1].head.x - p[0].head.x > 1.4 * gap);
    if (up > 0
        && down > 0
        && !melodic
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
            let mut count = group
                .iter()
                .take_while(|n| n.head.x - first.head.x < 0.6 * gap)
                .count();
            if count == 1
                && let Some(next) = group.get(1)
                && (next.head.step - first.head.step).abs() == 1
                && next.open == first.open
                && next.up == first.up
                && (0.8..1.45).contains(&((next.head.x - first.head.x) / gap))
                && (next.displaced
                    || first.displaced
                    || (next.stem_height - first.stem_height).abs() < 1.2)
            {
                count = 2;
            }
            let chord = &group[..count];
            if count == 1 {
                m.warnings.insert("assumed vocal unison");
            }
            if count > 2 {
                m.warnings.insert("more than two vocal pitches");
            }
            let mut high = *chord.iter().max_by_key(|n| n.head.step).unwrap();
            let mut low = *chord.iter().min_by_key(|n| n.head.step).unwrap();
            if count == 2
                && high.up == low.up
                && high.open == low.open
                && high.beams.abs_diff(low.beams) == 1
                && !high.dotted
                && !low.dotted
            {
                // Only one end of a shared stem may show its flag.
                let beams = high.beams.max(low.beams);
                high.beams = beams;
                low.beams = beams;
            }
            upper.stemmed.push(high);
            lower.stemmed.push(low);
            group = &group[count..];
        }
    }
    [upper, lower]
}

// Audit the final logical lanes (including cross-staff movements). Count
// the union of sounding intervals and explicit rests, excluding XML padding.
fn timing_gaps(m: &Measure) -> Vec<serde_json::Value> {
    let mut issues = vec![];
    let end = m.length();
    for (lane, staff) in m.rows.iter().enumerate() {
        let mut spans: Vec<_> = m
            .events
            .iter()
            .filter(|n| n.lane == lane)
            .map(|n| (n.start, n.start + n.duration))
            .collect();
        spans.sort_unstable();
        let mut cursor = 0;
        let mut missing = 0;
        for (start, stop) in &spans {
            missing += start.min(&end).saturating_sub(cursor);
            cursor = cursor.max(*stop);
        }
        missing += end.saturating_sub(cursor);
        let excess = cursor.saturating_sub(end);
        if missing > 0 || excess > 0 {
            issues.push(
                json!({"lane":lane+1,"staff":staff.sub,"empty":spans.is_empty(),
                "uncovered_ticks":missing,"overrun_ticks":excess}),
            );
        }
    }
    issues
}

pub fn run(pages: &[Layout], meter: (u32, u32), initial: Option<i32>, out: &Path) -> Result<()> {
    let main = read(pages, meter, initial, out, None)?;
    if pages
        .iter()
        .any(|page| page.systems.iter().any(|s| page.has_piano_ossia(s)))
    {
        read(
            pages,
            meter,
            initial,
            &out.with_extension("ossia.musicxml"),
            Some(&main),
        )?;
    }
    Ok(())
}

// Resolve only arcs joining contiguous attacks in the same voice.
// A tied accidental remains in force for the continuation, but must
// not alter a later untied attack in the new bar.
fn apply_ties(measures: &mut [Measure], rows: &[Row]) {
    for (k, row) in rows.iter().take(6).enumerate() {
        if rows.len() > 6 && k >= 4 {
            break;
        }
        if row.tie_candidates.is_empty() {
            continue;
        }
        for &(x, y, _) in &row.tie_candidates {
            for lane in 0..6 {
                let physical = if rows.len() == 2 {
                    if lane < 4 {
                        continue;
                    }
                    lane - 4
                } else if rows.len() == 4 {
                    if lane < 4 { lane / 2 } else { lane - 2 }
                } else {
                    lane
                };
                if physical != k {
                    continue;
                }
                let locate = |x: f64| {
                    measures.iter().enumerate().find_map(|(i, m)| {
                        if x <= m.left || x >= m.right {
                            return None;
                        }
                        let idx = m
                            .events
                            .iter()
                            .position(|e| e.row == lane && e.pitch.is_some() && e.x == x)?;
                        Some((i, idx))
                    })
                };
                let (Some((i, a)), Some((j, b))) = (locate(x), locate(y)) else {
                    continue;
                };
                let left = &measures[i].events[a];
                let right = &measures[j].events[b];
                if left.pitch != right.pitch
                    || left.voice != right.voice
                    || left.tied_out
                    || right.tied_in
                    || (left.alter != right.alter && (right.explicit || i == j))
                {
                    continue;
                }
                let end = left.start + left.duration;
                if !((i == j && end == right.start)
                    || (j == i + 1 && end == measures[i].length() && right.start == 0))
                {
                    continue;
                }
                let alter = left.alter;
                measures[i].events[a].tied_out = true;
                measures[j].events[b].tied_in = true;
                measures[j].events[b].alter = alter;
            }
        }
    }
}

fn tie_across_systems(previous: &mut Measure, next: &mut Measure, prev_rows: &[Row], rows: &[Row]) {
    for lane in 0..4 {
        let physical = |size| if size == 4 { lane / 2 } else { lane };
        let (Some((x, out)), Some((y, inc))) = (
            prev_rows[physical(prev_rows.len())].outgoing_arc,
            rows[physical(rows.len())].incoming_arc,
        ) else {
            continue;
        };
        if out < 0.63 || inc < 0.52 {
            continue;
        }
        let length = previous.length();
        let Some(a) = previous.events.iter_mut().find(|e| {
            e.row == lane
                && e.x == x
                && e.pitch.is_some()
                && e.start + e.duration == length
                && !e.tied_out
        }) else {
            continue;
        };
        let Some(b) = next.events.iter_mut().find(|e| {
            e.row == lane && e.x == y && e.pitch == a.pitch && e.start == 0 && !e.tied_in
        }) else {
            continue;
        };
        if a.alter == b.alter || !b.explicit {
            a.tied_out = true;
            b.tied_in = true;
            b.alter = a.alter;
        }
    }
}

fn read(
    pages: &[Layout],
    meter: (u32, u32),
    initial: Option<i32>,
    out: &Path,
    primary: Option<&[Measure]>,
) -> Result<Vec<Measure>> {
    let alternative = primary.is_some();
    let mut fifths = initial.unwrap_or_default();
    let mut current = meter;
    let mut canceled = false;
    let mut measures = vec![];
    let mut replacements = vec![];
    let mut last_rows = None;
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
            let paired = page.has_piano_ossia(s);
            ensure!(
                (matches!(s.last_staff + 1 - s.first_staff, 2 | 4 | 6) || paired)
                    && !s.bar_ends.is_empty(),
                "Expected two, four or six staves and visible barlines on page {}, system {}",
                page.page,
                idx + 1
            );
            let rows = &page.staves[s.first_staff - 1..s.last_staff];
            let condensed = rows.len() == 4;
            let piano = rows.len() == 2;
            ensure!(
                last_rows.is_none_or(|r: &[Row]| (r.len() == 2) == piano),
                "Mixed piano and choir systems"
            );
            let system_start = measures.len();
            let mut left = 0.;
            for (j, &x) in s.bar_ends.iter().enumerate() {
                if canceled && j == 0 {
                    fifths = 0;
                }
                if !measures.is_empty()
                    && let Some(&Some(time)) = s.meters.get(j)
                {
                    current = time;
                }
                let observed = s.signatures.get(j).copied().flatten();
                // An explicit key is more reliable than a single new
                // estimate at a system boundary on a two-staff score.
                let uncertain_key =
                    piano && j == 0 && initial.is_some() && observed.is_some_and(|v| v != fifths);
                if (initial.is_none() || !measures.is_empty())
                    && !uncertain_key
                    && let Some(v) = observed
                {
                    fifths = v;
                }
                let right = x as f64;
                // An ossia can start or stop mid-system. Require staff
                // evidence within this measure and an actual note.
                let use_small = paired
                    && rows[4..6]
                        .iter()
                        .all(|r| r.centers.iter().any(|&(u, _)| u > left && u < right))
                    && rows[4..6].iter().any(|r| {
                        r.stemmed
                            .iter()
                            .map(|n| n.head.x)
                            .chain(r.whole_heads.iter().map(|h| h.x))
                            .any(|u| u > left + r.gap && u < right - r.gap)
                    });
                let selected;
                let rows = if paired {
                    let offset = if alternative && use_small { 4 } else { 6 };
                    selected = [&rows[..4], &rows[offset..offset + 2]].concat();
                    &selected[..]
                } else {
                    rows
                };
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
                    rows: (0usize..6)
                        .map(|i| {
                            (
                                i,
                                &rows[if piano {
                                    i.saturating_sub(4)
                                } else if !condensed {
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
                if uncertain_key {
                    m.warnings.insert("check key signature at system start");
                }
                for (i, row) in rows[rows.len() - 2..].iter().enumerate() {
                    let staff = &mut m.rows[4 + i];
                    let first = row
                        .stemmed
                        .iter()
                        .map(|n| n.head.x)
                        .chain(row.whole_heads.iter().map(|n| n.x))
                        .filter(|&x| x > left && x < right)
                        .min_by(f64::total_cmp)
                        .unwrap_or(left);
                    for &(x, clef) in &row.clef_changes {
                        if x <= first {
                            staff.clefs[0].1 = clef;
                        } else if x < right {
                            staff.clefs.push((x, clef));
                            m.warnings.insert("check piano clef change");
                        }
                    }
                }
                if use_small {
                    replacements.push(measures.len() + 1);
                    m.warnings.insert(if alternative {
                        "check ossia piano"
                    } else {
                        "alternate piano available"
                    });
                }
                if piano {
                    lane(&mut m, &rows[0], 4);
                    lane(&mut m, &rows[1], 5);
                } else if condensed {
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
                cross_staff(&mut m, &rows[rows.len() - 2]);
                overlapping_piano(&mut m);
                compound_columns(&mut m, rows);
                scale_time(&mut m);
                final_triplet(&mut m, &rows[rows.len() - 2]);
                piano_triplets(&mut m, rows);
                align_attacks(&mut m);
                // Alternative accompaniment must never move vocal attacks.
                if let Some(main) = primary {
                    let original = &main[measures.len()];
                    m.events.retain(|e| e.row >= 4);
                    m.events
                        .extend(original.events.iter().filter(|e| e.row < 4).cloned());
                }
                measures.push(m);
                left = right;
            }
            apply_ties(&mut measures[system_start..], rows);
            let (before, after) = measures.split_at_mut(system_start);
            if let (Some(prev), Some(last), Some(first)) =
                (last_rows, before.last_mut(), after.first_mut())
                && !piano
            {
                tie_across_systems(last, first, prev, rows);
            }
            last_rows = Some(rows);
            canceled = s.trailing_cancellation;
        }
    }
    if last_rows.is_some_and(|r| r.len() == 2) {
        for m in &mut measures {
            m.rows.drain(..4);
            for e in &mut m.events {
                e.row -= 4;
                e.lane -= 4;
            }
        }
    }
    let mut timing_measures = 0;
    let results: Vec<_> = measures
        .iter_mut()
        .enumerate()
        .map(|(i, m)| {
            let issues=timing_gaps(m);
            m.warnings.remove("check rhythm or missing rests");
            if !issues.is_empty() {
                timing_measures+=1;
                m.warnings.insert("check final rhythm or missing rests");
            }
            json!({"measure":i+1,"page":m.page,"system":m.system,"meter":m.meter,"fifths":m.fifths,"warnings":m.warnings,
                "ticks_per_quarter":8*m.tick_scale,"timing_issues":issues})
        })
        .collect();
    let notes = measures
        .iter()
        .flat_map(|m| &m.events)
        .filter(|n| n.pitch.is_some())
        .count();
    let summary = json!({"pages":pages.len(),"measures":measures.len(),"timing_measures":timing_measures,"flagged_measures":measures.iter().filter(|m|!m.warnings.is_empty()).count(),"notes":notes});
    ensure!(
        measures.iter().any(|m| !m.events.is_empty()),
        "No notes detected"
    );
    let xml = crate::musicxml::export(&measures);
    roxmltree::Document::parse(&xml)?;
    let report = json!({"engine":"native scan","status":"experimental","summary":summary,"measures":results,"meter":meter,"initial_fifths":initial,"ossia_measures":replacements,"use_ossia":alternative});
    fs::write(
        out.with_extension("json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    fs::write(out, xml)?;
    println!("{} {summary} (experimental)", out.display());
    Ok(measures)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coverage_uses_logical_lane_and_counts_chords_once() {
        let staff = Staff {
            left: 0.,
            right: 100.,
            gap: 8.,
            mid: 80.,
            part: 4,
            sub: 1,
            clefs: vec![],
        };
        let mut m = Measure {
            page: 1,
            system: 1,
            left: 0.,
            right: 100.,
            tick_scale: 3,
            meter: (2, 4),
            fifths: 0,
            rows: vec![staff; 2],
            warnings: Default::default(),
            events: vec![],
        };
        for (start, duration) in [(0, 24), (0, 24), (30, 24)] {
            m.events.push(Event {
                start,
                duration,
                lane: 1,
                row: 0,
                ..Default::default()
            });
        }
        let issues = timing_gaps(&m);
        assert_eq!(issues[0]["empty"], true);
        assert_eq!(issues[1]["uncovered_ticks"], 6);
        assert_eq!(issues[1]["overrun_ticks"], 6);
        m.events[2].start = 24;
        assert_eq!(timing_gaps(&m).len(), 1);
    }

    #[test]
    fn piano_triplet_must_start_on_a_beat() {
        let mut notes: Vec<_> = (0..3)
            .map(|i| Event {
                lane: 4,
                voice: 1,
                start: 4 * i + 4,
                duration: 4,
                ..Default::default()
            })
            .collect();
        assert!(!triplets(&mut notes, 4, &[]));
        for n in &mut notes {
            n.start -= 4;
        }
        assert!(triplets(&mut notes, 4, &[]));
    }
    #[test]
    fn dotted_chord_can_overlap_five_eighth_notes() {
        let staff = Staff {
            left: 0.,
            right: 140.,
            gap: 8.,
            mid: 80.,
            part: 4,
            sub: 1,
            clefs: vec![(0., '&')],
        };
        let mut m = Measure {
            page: 1,
            system: 1,
            left: 0.,
            right: 140.,
            tick_scale: 1,
            meter: (6, 8),
            fifths: 0,
            rows: vec![staff; 5],
            warnings: Default::default(),
            events: vec![],
        };
        for (k, x) in [20., 20., 40., 60., 80., 100., 120.]
            .into_iter()
            .enumerate()
        {
            m.events.push(Event {
                x,
                row: 4,
                voice: 1,
                pitch: Some(30 + k as i32),
                start: if k < 2 { 0 } else { 4 * k as u32 + 4 },
                duration: if k < 2 { 12 } else { 4 },
                dotted: k < 2,
                ..Default::default()
            });
        }
        overlapping_piano(&mut m);
        assert_eq!(
            m.events
                .iter()
                .map(|e| (e.start, e.voice))
                .collect::<Vec<_>>(),
            [(0, 2), (0, 2), (4, 1), (8, 1), (12, 1), (16, 1), (20, 1)]
        );
    }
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
        assert!(triplets(&mut notes, 4, &[]));
        assert!(notes[..3].iter().all(|n| n.triplet));
        assert!(notes[3..].iter().all(|n| !n.triplet));
        assert!(!triplets(&mut notes, 2, &[]));
    }
}
