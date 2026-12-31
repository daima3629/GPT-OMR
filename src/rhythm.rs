use crate::{
    layout::PIANO,
    pdf::Line,
    recognition::{Event, Measure},
};
use std::collections::{BTreeMap, BTreeSet};

fn columns(notes: &[Event], ids: &[usize]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = vec![];
    let mut order = ids.to_vec();
    order.sort_by(|&a, &b| notes[a].x.total_cmp(&notes[b].x));
    for i in order {
        if let Some(group) = groups
            .last_mut()
            .filter(|g| notes[i].x - notes[g[0]].x <= 1.5)
        {
            group.push(i)
        } else {
            groups.push(vec![i])
        }
    }
    groups
}

fn align_chords(notes: &mut [Event], lines: &[Line]) {
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, e) in notes.iter().enumerate() {
        if let Some(stem) = e.stem
            && "œ˙".contains(e.symbol)
        {
            groups.entry((e.row, stem, e.symbol)).or_default().push(i);
        }
    }
    // Seconds can place noteheads on opposite sides of one stem.
    for ((_, stem, _), ids) in groups {
        if ids.len() < 2 {
            continue;
        }
        let line = lines[stem];
        let ys = ids.iter().map(|&i| notes[i].y);
        let up = ys.clone().fold(f64::INFINITY, f64::min) - line.top
            > line.bottom - ys.fold(f64::NEG_INFINITY, f64::max);
        let position = if up {
            notes[ids[0]].x
        } else {
            notes[ids[ids.len() - 1]].x
        };
        let duration = ids.iter().map(|&i| notes[i].duration).max().unwrap();
        let dot = ids.iter().any(|&i| notes[i].dotted);
        for i in ids {
            notes[i].x = position;
            notes[i].duration = duration;
            notes[i].dotted = dot;
        }
    }
}

pub fn schedule(m: &mut Measure, lines: &[Line]) {
    let length = m.length();
    let mut piano = vec![];
    let mut sounding = vec![];
    let mut lanes = vec![vec![]; m.rows.len()];
    for (i, e) in m.events.iter_mut().enumerate() {
        if e.symbol == '!' {
            continue;
        }
        let row = &m.rows[e.row];
        if row.part == PIANO {
            piano.push(i);
            if let Some(stem) = e.stem
                && e.duration <= 6
            {
                let line = lines[stem];
                let (other, tip) = if row.sub == 1 {
                    (e.row + 1, line.bottom)
                } else {
                    (e.row - 1, line.top)
                };
                if line.bottom - line.top > 7. * row.gap
                    && (tip - m.rows[other].mid).abs() < 3.5 * row.gap
                {
                    e.lane = other;
                }
            }
        }
        sounding.push(i);
        lanes[e.lane].push(i);
    }
    align_chords(&mut m.events, lines);
    // Trust only complete time axes. The combined piano often supplies
    // subdivisions missing from any single vocal part.
    let mut anchors = BTreeMap::new();
    for ids in [&piano, &sounding].into_iter().chain(&lanes) {
        let mut clock = 0;
        let mut times = vec![];
        for group in columns(&m.events, ids) {
            times.push(((m.events[group[0]].x * 10.).round() as i32, clock));
            clock += group.iter().map(|&i| m.events[i].duration).min().unwrap();
        }
        if clock == length {
            for (x, beat) in times {
                anchors.entry(x).or_insert(beat);
            }
        }
    }
    if anchors.is_empty() && !sounding.is_empty() {
        m.warnings.insert("uncertain beat positions");
    }
    let mut remove = BTreeSet::new();
    let mut voice_counts = vec![0; lanes.len()];
    for (row, ids) in lanes.iter().enumerate() {
        let mut ends = vec![];
        let mut extent = 0;
        for group in columns(&m.events, ids) {
            let x = m.events[group[0]].x;
            let distance = |pos: i32| (pos as f64 / 10. - x).abs();
            let hit = anchors
                .iter()
                .filter(|&(&pos, _)| distance(pos) < 1.6)
                .min_by(|a, b| distance(*a.0).total_cmp(&distance(*b.0)));
            let mut start =
                hit.map_or_else(|| ends.iter().copied().max().unwrap_or(0), |(_, t)| *t);
            if hit.is_none()
                && !ends.is_empty()
                && anchors
                    .iter()
                    .any(|(&pos, &t)| pos as f64 / 10. > x && start >= t)
            {
                start = *ends.iter().min().unwrap();
            }
            extent += group.iter().map(|&i| m.events[i].duration).max().unwrap();
            let mut assigned = BTreeMap::new();
            for i in group {
                let e = &mut m.events[i];
                let key = (e.duration, e.pitch.is_none());
                e.start = start.min(length.saturating_sub(e.duration));
                if e.start != start || e.duration > length {
                    m.warnings.insert("verify measure end");
                }
                if let Some(&voice) = assigned.get(&key) {
                    if key.1 {
                        remove.insert(i);
                        m.warnings.insert("duplicate rest");
                    }
                    e.voice = voice;
                } else {
                    let v = ends
                        .iter()
                        .position(|&end| end <= e.start)
                        .unwrap_or(ends.len());
                    if v == ends.len() {
                        ends.push(0)
                    }
                    ends[v] = e.start + e.duration;
                    e.voice = v + 1;
                    assigned.insert(key, e.voice);
                }
            }
        }
        if ends.len() > 1 {
            m.warnings.insert("multiple voices");
        }
        if !ids.is_empty() && extent != length {
            m.warnings.insert("verify voice duration");
        }
        voice_counts[row] = ends.len();
    }
    let mut rests = BTreeSet::new();
    for (i, e) in m.events.iter_mut().enumerate() {
        if e.symbol == '!' {
            if !rests.insert(e.row) {
                remove.insert(i);
            }
            e.voice = voice_counts[e.row] + 1;
            if e.voice > 1 {
                m.warnings.insert("check whole-measure rest");
            }
        }
    }
    m.events = std::mem::take(&mut m.events)
        .into_iter()
        .enumerate()
        .filter_map(|(i, e)| (!remove.contains(&i)).then_some(e))
        .collect();
}

pub fn connect_ties(measures: &mut [Measure]) {
    let mut endings = BTreeMap::<(usize, usize, i32), (usize, usize)>::new();
    for n in 0..measures.len() {
        let mut current = BTreeMap::new();
        let mut order: Vec<_> = (0..measures[n].events.len()).collect();
        order.sort_by_key(|&i| measures[n].events[i].start);
        for i in order {
            let e = &measures[n].events[i];
            let Some(pitch) = e.pitch else { continue };
            let row = &measures[n].rows[e.row];
            let key = (row.part, row.sub, pitch);
            let end = e.start + e.duration;
            let mut previous = if e.start == 0 {
                endings.get(&key).copied()
            } else {
                current.get(&(key, e.start)).copied()
            };
            if previous.is_none() && e.arc && e.start == 0 && row.part < PIANO {
                let mut options = endings.iter().filter(|&(&(p, _, note), &(bar, id))| {
                    p == row.part && pitch == note && !measures[bar].events[id].tied_out
                });
                if let Some((_, &candidate)) = options.next()
                    && options.next().is_none()
                {
                    previous = Some(candidate)
                }
            }
            if e.arc
                && let Some((bar, id)) = previous
            {
                let prior = &measures[bar].events[id];
                let alter = prior.alter;
                if !prior.tied_out && (!e.explicit || e.alter == alter) {
                    measures[bar].events[id].tied_out = true;
                    measures[n].events[i].tied_in = true;
                    measures[n].events[i].alter = alter;
                }
            }
            current.insert((key, end), (n, i));
        }
        endings = current
            .into_iter()
            .filter_map(|((key, end), v)| (end == measures[n].length()).then_some((key, v)))
            .collect();
    }
}
