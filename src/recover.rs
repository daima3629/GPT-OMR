//! Use physical whole-note observations only on unambiguous scanned bars.
use crate::{
    heads::Head,
    reconcile::{groups, replace, text},
    scan::{Layout, Row},
};
use anyhow::Result;
use roxmltree::{Document, Node};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fmt::Write};

#[derive(Default)]
struct State {
    divisions: Option<u32>,
    meter: Option<(u32, u32)>,
    fifths: i32,
    centers: [Option<i32>; 2],
}
impl State {
    fn attributes(&mut self, m: Node) {
        for attrs in m.children().filter(|n| n.has_tag_name("attributes")) {
            if let Some(d) = text(attrs, "divisions") {
                self.divisions = d.parse().ok();
            }
            for key in attrs.children().filter(|n| n.has_tag_name("key")) {
                if let Some(v) = text(key, "fifths").and_then(|f| f.parse().ok()) {
                    self.fifths = v;
                }
            }
            for time in attrs.children().filter(|n| n.has_tag_name("time")) {
                self.meter = text(time, "beats")
                    .zip(text(time, "beat-type"))
                    .and_then(|(b, u)| crate::audit::meter(&format!("{b}/{u}")).ok());
            }
            for clef in attrs.children().filter(|c| c.has_tag_name("clef")) {
                let index = clef
                    .attribute("number")
                    .unwrap_or("1")
                    .parse::<usize>()
                    .unwrap_or(0);
                if !(1..=2).contains(&index) {
                    continue;
                }
                let octave = text(clef, "clef-octave-change")
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(0);
                let line = text(clef, "line")
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(0);
                let base = match text(clef, "sign") {
                    Some("G") => 32,
                    Some("F") => 24,
                    Some("C") => 28,
                    _ => continue,
                };
                self.centers[index - 1] = ((1..=5).contains(&line) && (-2..=2).contains(&octave))
                    .then(|| base + (3 - line) * 2 + 7 * octave);
            }
        }
    }
    fn chord(&self, heads: &[Head], staff: usize, multiple: bool, voice: usize) -> Option<String> {
        let dotted = self.meter == Some((12, 8));
        let ticks = self.divisions?.checked_mul(if dotted { 6 } else { 4 })?;
        let center = self.centers[staff - 1]?;
        let mut xml = String::new();
        for (i, h) in heads.iter().enumerate() {
            let pitch = center + h.step;
            if !(0..70).contains(&pitch) {
                return None;
            }
            let step = crate::recognition::step(pitch);
            let alteration = h
                .accidental
                .unwrap_or_else(|| crate::keys::alter(step, self.fifths));
            xml.push_str("<note>");
            if i > 0 {
                xml.push_str("<chord/>");
            }
            write!(xml, "<pitch><step>{step}</step>").unwrap();
            if alteration != 0 {
                write!(xml, "<alter>{alteration}</alter>").unwrap();
            }
            write!(xml,"<octave>{}</octave></pitch><duration>{ticks}</duration><voice>{voice}</voice><type>whole</type>",pitch/7).unwrap();
            if dotted {
                xml.push_str("<dot/>");
            }
            if let Some(a) = h.accidental {
                let sign = match a {
                    -2 => "flat-flat",
                    2 => "double-sharp",
                    -1 => "flat",
                    1 => "sharp",
                    _ => "natural",
                };
                write!(xml, "<accidental>{sign}</accidental>").unwrap();
            }
            if multiple {
                write!(xml, "<staff>{staff}</staff>").unwrap();
            }
            xml.push_str("</note>");
        }
        Some(xml)
    }
}

fn candidate(row: &Row, left: usize, right: usize) -> Vec<Head> {
    let mut heads: Vec<_> = row
        .whole_heads
        .iter()
        .copied()
        .filter(|h| {
            h.x > left as f64 + row.gap && h.x < right as f64 - row.gap && h.step.abs() <= 10
        })
        .collect();
    if heads.is_empty() || heads.last().unwrap().x - heads[0].x > 1.8 * row.gap {
        return vec![];
    }
    heads.sort_by_key(|h| h.step);
    if heads.windows(2).any(|pair| pair[0].step == pair[1].step) {
        return vec![];
    }
    heads
}

fn add_voices(
    m: Node,
    rows: &[Row],
    state: &State,
    bar: (usize, usize),
    edits: &mut Vec<crate::reconcile::Edit>,
) -> Option<(usize, String, usize)> {
    let (beats, unit) = state.meter?;
    let dotted = (beats, unit) == (12, 8);
    let ticks = state.divisions?.checked_mul(if dotted { 6 } else { 4 })?;
    if (beats != unit && !dotted)
        || m.attribute("implicit") == Some("yes")
        || !m.document().input_text()[m.range()].ends_with("</measure>")
    {
        return None;
    }
    let mut cursor = 0i64;
    let mut occupied = BTreeSet::new();
    let mut existing = BTreeSet::new();
    let mut voices = BTreeSet::new();
    let mut insert = m.range().end.checked_sub("</measure>".len())?;
    for n in m.children().filter(Node::is_element) {
        if n.has_tag_name("barline") && n.attribute("location") != Some("left") {
            insert = n.range().start;
            break;
        }
        if matches!(n.tag_name().name(), "note" | "backup" | "forward") {
            let d = text(n, "duration").unwrap_or("0").parse::<i64>().ok()?;
            if !n.children().any(|c| c.has_tag_name("chord")) {
                cursor = cursor.checked_add(if n.has_tag_name("backup") {
                    d.checked_neg()?
                } else {
                    d
                })?;
            }
            if n.has_tag_name("note") {
                let staff = text(n, "staff").unwrap_or("1").parse::<usize>().ok()?;
                occupied.insert(staff);
                if d >= ticks as i64 || text(n, "type") == Some("whole") {
                    existing.insert(staff);
                }
                voices.insert(text(n, "voice").unwrap_or("1").parse::<usize>().ok()?);
            }
        }
    }
    if cursor < 0 || cursor > ticks as i64 {
        return None;
    }
    let mut patch = String::new();
    let mut carried = vec![];
    let mut added = 0;
    for (i, row) in rows.iter().enumerate() {
        let staff = i + 1;
        if existing.contains(&staff) {
            continue;
        }
        let heads = candidate(row, bar.0, bar.1);
        if dotted
            && (occupied.contains(&staff) || heads.len() < 2 || !heads.iter().all(|h| h.whole_dot))
        {
            continue;
        }
        let vocal_counterpoint = rows.len() == 1
            && voices.len() == 1
            && m.children()
                .filter(|n| n.has_tag_name("note") && n.children().any(|c| c.has_tag_name("pitch")))
                .count()
                >= 2;
        if heads.is_empty()
            || (occupied.contains(&staff)
                && ((!vocal_counterpoint && heads.len() < 2) || cursor != ticks as i64))
        {
            continue;
        }
        let low = i * 4 + 1;
        let voice = (low..low + 4).find(|v| !voices.contains(v))?;
        let chord = state.chord(&heads, staff, rows.len() > 1, voice)?;
        for h in heads.iter().filter(|h| h.accidental.is_some()) {
            let pitch = state.centers[i]? + h.step;
            let step = crate::recognition::step(pitch);
            let octave = (pitch / 7).to_string();
            let same: Vec<_> = m
                .children()
                .filter(|n| {
                    n.has_tag_name("note")
                        && text(*n, "staff").unwrap_or("1").parse::<usize>().ok() == Some(staff)
                        && n.children().any(|p| {
                            p.has_tag_name("pitch")
                                && text(p, "step").and_then(|s| s.chars().next()) == Some(step)
                                && text(p, "octave") == Some(&octave)
                        })
                })
                .collect();
            if same.iter().all(|n| text(*n, "accidental").is_none()) {
                for n in same {
                    crate::keys::retune(
                        n,
                        crate::keys::alter(step, state.fifths),
                        h.accidental?,
                        &mut carried,
                    );
                }
            }
        }
        if cursor > 0 {
            write!(patch, "<backup><duration>{cursor}</duration></backup>").unwrap();
        }
        patch.push_str(&chord);
        cursor = ticks as i64;
        voices.insert(voice);
        added += heads.len();
    }
    edits.extend(carried);
    (added > 0).then_some((insert, patch, added))
}

// Re-read one damaged stream of vocal notes. Only use an independent,
// complete optical rhythm with a close pitch match to the original stream.
fn diamond_line(
    m: Node,
    row: &Row,
    state: &State,
    bounds: (usize, usize),
) -> Option<crate::reconcile::Edit> {
    if !row
        .stemmed
        .iter()
        .any(|n| n.head.diamond && n.head.x > bounds.0 as f64 && n.head.x < bounds.1 as f64)
    {
        return None;
    }
    let events =
        crate::native::vocal_events(row, bounds, state.centers[0]?, state.meter?, state.fifths)?;
    if events.iter().filter(|e| e.symbol == '◇').count() < 2
        || events.iter().any(|e| e.pitch.is_some() && e.symbol != '◇')
    {
        return None;
    }
    let elements: Vec<_> = m.children().filter(Node::is_element).collect();
    let start = elements.iter().position(|n| n.has_tag_name("note"))?;
    let end = elements
        .iter()
        .rposition(|n| n.has_tag_name("note") || n.has_tag_name("backup"))?;
    let mut old = vec![];
    let mut directions = String::new();
    let raw = m.document().input_text();
    for (i, &n) in elements[start..=end].iter().enumerate() {
        match n.tag_name().name() {
            "direction" if old.is_empty() => directions.push_str(&raw[n.range()]),
            "backup" if i + start == end => {}
            "note"
                if !n.descendants().any(|c| {
                    matches!(c.tag_name().name(), "tie" | "tuplet" | "grace" | "chord")
                }) =>
            {
                if crate::split::pitch(n) >= 0 {
                    old.push(n);
                }
            }
            _ => return None,
        }
    }
    let mut xml = String::new();
    let mut matched = 0usize;
    for e in events {
        let ticks = e.duration.checked_mul(state.divisions?)?;
        if !ticks.is_multiple_of(24) {
            return None;
        }
        if e.pitch.is_some() {
            xml.push_str(&std::mem::take(&mut directions));
        }
        let mut s = String::new();
        crate::musicxml::note(&mut s, &e, 1, 1, false, 3, ticks / 24);
        if let Some(&n) = old.get(matched)
            && e.pitch == Some(crate::split::pitch(n))
        {
            matched += 1;
            let pos = s.rfind("</note>")?;
            for child in n
                .children()
                .rev()
                .filter(|n| n.has_tag_name("lyric") || n.has_tag_name("notations"))
            {
                s.insert_str(pos, &raw[child.range()]);
            }
        }
        xml.push_str(&s);
    }
    (matched == old.len()).then(|| {
        (
            elements[start].range().start..elements[end].range().end,
            xml,
        )
    })
}

fn vocal_line(
    m: Node,
    row: &Row,
    state: &State,
    bar: (usize, usize),
) -> Option<crate::reconcile::Edit> {
    let div = state.divisions?;
    let (beats, unit) = state.meter?;
    let expected = div.checked_mul(beats * 4)?;
    if !expected.is_multiple_of(unit) || m.attribute("implicit") == Some("yes") {
        return None;
    }
    let expected = expected / unit;
    let nodes: Vec<_> = m.children().filter(Node::is_element).collect();
    let first = nodes
        .iter()
        .position(|n| n.has_tag_name("note") && n.children().any(|p| p.has_tag_name("pitch")))?;
    let last = nodes
        .iter()
        .rposition(|n| n.has_tag_name("note") && n.children().any(|p| p.has_tag_name("pitch")))?;
    let old = &nodes[first..=last];
    if old.iter().any(|n| {
        !n.has_tag_name("note")
            || n.children()
                .any(|c| matches!(c.tag_name().name(), "rest" | "grace" | "time-modification"))
    }) || nodes
        .iter()
        .take(last + 1)
        .any(|n| n.has_tag_name("backup"))
        || nodes.iter().any(|n| n.has_tag_name("forward"))
    {
        return None;
    }
    let mut extent = 0u32;
    let mut rests = 0u32;
    for n in nodes.iter().filter(|n| n.has_tag_name("note")) {
        let d = text(*n, "duration")?.parse::<u32>().ok()?;
        if !n.children().any(|c| c.has_tag_name("chord")) {
            extent = extent.checked_add(d)?;
        }
        if n.children().any(|c| c.has_tag_name("rest")) {
            rests = rests.checked_add(d)?;
        }
    }
    if extent == expected
        && !old
            .iter()
            .any(|n| n.children().any(|c| c.has_tag_name("chord")))
    {
        return None;
    }
    let heads: Vec<_> = row
        .stemmed
        .iter()
        .filter(|n| {
            n.head.x > bar.0 as f64 + row.gap * 0.5 && n.head.x < bar.1 as f64 - row.gap * 0.5
        })
        .collect();
    if heads.len() < 2
        || heads.len().abs_diff(old.len()) > 2
        || heads
            .windows(2)
            .any(|w| w[1].head.x - w[0].head.x < row.gap)
    {
        return None;
    }
    if extent == expected
        && heads.len()
            <= old
                .iter()
                .filter(|n| !n.children().any(|c| c.has_tag_name("chord")))
                .count()
    {
        return None;
    }
    let mut xml = String::new();
    let mut active = std::collections::BTreeMap::new();
    let mut matched = 0;
    let mut offset = 0;
    let last_x = heads.last()?.head.x;
    for n in heads {
        let value = if n.open { 16 } else { 8 >> n.beams };
        let num = div.checked_mul(value * if n.dotted { 3 } else { 2 })?;
        if !num.is_multiple_of(16) {
            return None;
        }
        let duration = num / 16;
        rests = rests.checked_add(duration)?;
        let pitch = state.centers[0]? + n.head.step;
        let step = crate::recognition::step(pitch);
        let octave = pitch / 7;
        let found = old
            .iter()
            .enumerate()
            .skip(offset)
            .take(2)
            .find(|(_, note)| {
                note.children().any(|p| {
                    p.has_tag_name("pitch")
                        && text(p, "step").and_then(|s| s.chars().next()) == Some(step)
                        && text(p, "octave").and_then(|s| s.parse::<i32>().ok()) == Some(octave)
                })
            });
        let mut extra = String::new();
        let mut ties = String::new();
        if let Some((index, &note)) = found {
            matched += 1;
            offset = index + 1;
            for child in note.children().filter(|c| c.has_tag_name("tie")) {
                ties.push_str(&m.document().input_text()[child.range()]);
            }
            for child in note
                .children()
                .filter(|c| c.has_tag_name("lyric") || c.has_tag_name("notations"))
            {
                extra.push_str(&m.document().input_text()[child.range()]);
            }
        }
        if let Some(a) = n.head.accidental {
            active.insert(pitch, a);
        }
        let alt = active
            .get(&pitch)
            .copied()
            .unwrap_or_else(|| crate::keys::alter(step, state.fifths));
        let name = match value {
            16 => "half",
            8 => "quarter",
            4 => "eighth",
            2 => "16th",
            _ => "32nd",
        };
        let dot = if n.dotted { "<dot/>" } else { "" };
        write!(xml,"<note><pitch><step>{step}</step><alter>{alt}</alter><octave>{octave}</octave></pitch><duration>{duration}</duration>{ties}<voice>1</voice><type>{name}</type>{dot}{extra}</note>").unwrap();
    }
    if rests < expected
        && first <= last
        && !nodes
            .iter()
            .any(|n| n.children().any(|c| c.has_tag_name("rest")))
    {
        let tail: Vec<_> = row
            .rests
            .iter()
            .filter(|r| r.x > last_x + row.gap && r.x < bar.1 as f64 - row.gap && !r.dotted)
            .collect();
        if let [r] = tail.as_slice()
            && let Some(duration) = div.checked_mul(r.duration)
            && duration.is_multiple_of(8)
            && duration / 8 == expected - rests
        {
            let name = match r.duration {
                4 => "eighth",
                8 => "quarter",
                _ => return None,
            };
            write!(
                xml,
                "<note><rest/><duration>{}</duration><voice>1</voice><type>{name}</type></note>",
                duration / 8
            )
            .unwrap();
            rests = expected;
        }
    }
    if matched * 2 < old.len() || rests != expected {
        return None;
    }
    let mut end = nodes[last].range().end;
    if let Some(n) = nodes.get(last + 1).filter(|n| n.has_tag_name("backup")) {
        if nodes[last + 2..].iter().any(|n| !n.has_tag_name("barline")) {
            return None;
        }
        end = n.range().end;
    }
    Some((nodes[first].range().start..end, xml))
}

// The stacked digits in a time signature sometimes become a chord
// preceding a complete line on the other hand. Require optical overlap,
// an explicit full-measure rest, and matching cursor arithmetic.
// Ignore a duplicate chord member only when the scan and the preceding
// tie both select the same single pitch on this stem.
fn duplicate_unison(
    m: Node,
    row: &Row,
    state: &State,
    left: usize,
    right: usize,
) -> Option<crate::reconcile::Edit> {
    let chords = crate::pulse::attacks(m)?;
    let notes: Vec<_> = row
        .stemmed
        .iter()
        .filter(|h| h.head.x > left as f64 && h.head.x < right as f64)
        .collect();
    let mut index = 0;
    let mut removal = None;
    for (j, chord) in chords.iter().enumerate() {
        let mut pitches = vec![];
        for &n in chord {
            let p = crate::split::pitch(n);
            if p < 0 {
                continue;
            }
            if let Some(&other) = pitches.iter().find(|&&v| crate::split::pitch(v) == p) {
                let tied = |a: Node, kind: &str| {
                    a.children()
                        .any(|v| v.has_tag_name("tie") && v.attribute("type") == Some(kind))
                };
                if removal.is_some()
                    || !tied(other, "stop")
                    || !chords
                        .get(j.checked_sub(1)?)?
                        .iter()
                        .any(|&a| crate::split::pitch(a) == p && tied(a, "start"))
                    || text(n, "voice") != text(other, "voice")
                    || text(n, "stem") != text(other, "stem")
                    || n.descendants().any(|v| {
                        matches!(
                            v.tag_name().name(),
                            "alter" | "accidental" | "tie" | "notations" | "lyric"
                        )
                    })
                    || other.descendants().any(|v| v.has_tag_name("alter"))
                {
                    return None;
                }
                removal = Some((n.range(), String::new()));
            } else {
                pitches.push(n);
            }
        }
        let group = notes.get(index..index + pitches.len())?;
        let center = state.centers[0]?;
        if group
            .iter()
            .any(|a| a.both_stems || (a.head.x - group[0].head.x).abs() > row.gap * 0.55)
            || pitches.iter().any(|&n| {
                !group
                    .iter()
                    .any(|a| a.head.step + center == crate::split::pitch(n))
            })
        {
            return None;
        }
        index += group.len();
    }
    if index == notes.len() { removal } else { None }
}

// An arc from a held note to a shorter note sounding inside it cannot
// be a playback tie. Require just one isolated start/stop pair.
fn overlapping_tie(m: Node, state: &State) -> Option<Vec<crate::reconcile::Edit>> {
    let (beats, unit) = state.meter?;
    let end = state
        .divisions?
        .checked_mul(beats)?
        .checked_mul(4)?
        .checked_div(unit)?;
    let mut cursor = 0u32;
    let mut pair = vec![];
    for n in m
        .children()
        .filter(|n| matches!(n.tag_name().name(), "note" | "backup" | "forward"))
    {
        let d = text(n, "duration")?.parse::<u32>().ok()?;
        if n.has_tag_name("backup") {
            cursor = cursor.checked_sub(d)?;
            continue;
        }
        if n.children().any(|c| c.has_tag_name("chord")) {
            return None;
        }
        for t in n.children().filter(|c| c.has_tag_name("tie")) {
            pair.push((n, cursor, d, t.attribute("type")?));
        }
        cursor = cursor.checked_add(d)?;
    }
    let &[(stop, at, d, "stop"), (start, 0, held, "start")] = pair.as_slice() else {
        return None;
    };
    if at == 0
        || at.checked_add(d)? >= end
        || held != end
        || text(start, "voice") == text(stop, "voice")
        || crate::split::pitch(start) != crate::split::pitch(stop)
        || m.next_siblings()
            .skip(1)
            .find(|n| n.has_tag_name("measure"))?
            .descendants()
            .any(|n| {
                n.has_tag_name("tie")
                    && n.attribute("type") == Some("stop")
                    && n.parent()
                        .is_some_and(|v| crate::split::pitch(v) == crate::split::pitch(start))
            })
    {
        return None;
    }
    Some(
        [stop, start]
            .iter()
            .flat_map(|n| n.descendants())
            .filter(|n| matches!(n.tag_name().name(), "tie" | "tied"))
            .map(|n| (n.range(), String::new()))
            .collect(),
    )
}

// Reduced notes after a complete voice are grace notes if the image
// confirms a compact double-beamed group and both endpoint pitches.
fn trailing_graces(
    m: Node,
    row: &Row,
    state: &State,
    left: usize,
    right: usize,
) -> Option<Vec<crate::reconcile::Edit>> {
    let heads: Vec<_> = row
        .small_heads
        .iter()
        .filter(|h| h.x > left as f64 && h.x < right as f64)
        .collect();
    if !(2..=5).contains(&heads.len())
        || !heads
            .windows(2)
            .all(|p| (0.75..1.65).contains(&((p[1].x - p[0].x) / row.gap)))
    {
        return None;
    }
    let (beats, unit) = state.meter?;
    let end = state
        .divisions?
        .checked_mul(4)?
        .checked_mul(beats)?
        .checked_div(unit)?;
    let center = state.centers[0]?;
    let mut cursor = 0u32;
    let mut extra = vec![];
    let duration = |n: Node| text(n, "duration")?.parse::<u32>().ok();
    let mut changes = vec![];
    for n in m.children().filter(Node::is_element) {
        if n.has_tag_name("backup") {
            if cursor != duration(n)? || cursor <= end {
                return None;
            }
            changes.push((
                n.children().find(|a| a.has_tag_name("duration"))?.range(),
                format!("<duration>{end}</duration>"),
            ));
            break;
        }
        if n.has_tag_name("forward") {
            return None;
        }
        if !n.has_tag_name("note") {
            continue;
        }
        if cursor >= end {
            if cursor > end && extra.is_empty() {
                return None;
            }
            if text(n, "staff") != Some("1")
                || n.children().any(|c| {
                    matches!(
                        c.tag_name().name(),
                        "chord" | "lyric" | "rest" | "tie" | "accidental" | "grace"
                    )
                })
            {
                return None;
            }
            extra.push(n);
        }
        if !n.children().any(|c| c.has_tag_name("chord")) {
            cursor = cursor.checked_add(duration(n)?)?;
        }
    }
    if extra.len() != 2
        || changes.is_empty()
        || text(extra[0], "voice") != text(extra[1], "voice")
        || crate::split::pitch(extra[0]) != center + heads.first()?.step
        || crate::split::pitch(extra[1]) != center + heads.last()?.step
    {
        return None;
    }
    let voice = text(extra[0], "voice")?.parse::<usize>().ok()?;
    let mut xml = String::new();
    for (i, h) in heads.iter().enumerate() {
        let pitch = center + h.step;
        let step = crate::recognition::step(pitch);
        let alter = crate::keys::alter(step, state.fifths);
        let beam = if i == 0 {
            "begin"
        } else if i + 1 == heads.len() {
            "end"
        } else {
            "continue"
        };
        write!(xml, "<note><grace/><pitch><step>{step}</step>").ok()?;
        if alter != 0 {
            write!(xml, "<alter>{alter}</alter>").ok()?;
        }
        write!(xml,r#"<octave>{}</octave></pitch><voice>{voice}</voice><type>16th</type><stem>up</stem><staff>1</staff><beam number="1">{beam}</beam><beam number="2">{beam}</beam></note>"#,pitch/7).ok()?;
    }
    // A grace group before a backup is imported with the following
    // voice by some readers. Anchor the pickup to its resolution.
    let next = m
        .next_siblings()
        .skip(1)
        .find(|n| n.has_tag_name("measure"))?;
    let anchor = next
        .children()
        .find(|n| matches!(n.tag_name().name(), "note" | "backup" | "forward"))?;
    if text(anchor, "staff") != Some("1")
        || text(anchor, "voice") != text(extra[0], "voice")
        || !anchor.children().any(|n| n.has_tag_name("pitch"))
        || next.descendants().any(|n| {
            n.has_tag_name("fifths") && n.text().and_then(|t| t.parse().ok()) != Some(state.fifths)
        })
    {
        return None;
    }
    let pos = anchor.range().start;
    changes.push((pos..pos, xml));
    changes.push((extra[0].range(), String::new()));
    changes.push((extra[1].range(), String::new()));
    Some(changes)
}

// A short slur between identical chords can be read as a hollow head.
// Require the full optical pitch sequence and a complete parallel rhythm.
fn slur_artifact(
    m: Node,
    peer: Node,
    row: &Row,
    state: &State,
    left: usize,
    right: usize,
) -> Option<Vec<crate::reconcile::Edit>> {
    let div = state.divisions?;
    let end = div.checked_mul(6)?;
    let mut groups = crate::pulse::attacks(m)?;
    let parallel = crate::pulse::attacks(peer)?;
    let ticks = |n: Node| text(n, "duration")?.parse::<u32>().ok();
    let total = |groups: &[Vec<Node>]| {
        groups
            .iter()
            .try_fold(0u32, |v, g| v.checked_add(ticks(g[0])?))
    };
    if state.meter != Some((12, 8))
        || groups.len() != parallel.len() + 1
        || total(&parallel)? != end
        || total(&groups)? <= end
    {
        return None;
    }
    let x = |n: Node| n.attribute("default-x")?.parse::<f64>().ok();
    let k = groups.iter().position(|g| {
        g.len() == 1
            && text(g[0], "type") == Some("half")
            && g[0]
                .descendants()
                .any(|n| n.has_tag_name("slur") && n.attribute("type") == Some("stop"))
    })?;
    let suspect = groups.remove(k)[0];
    let previous = groups.get(k.checked_sub(1)?)?;
    let next = groups.get(k)?;
    if previous.len() < 2
        || !previous
            .iter()
            .map(|&n| crate::split::pitch(n))
            .eq(next.iter().map(|&n| crate::split::pitch(n)))
        || suspect.descendants().any(|n| {
            matches!(
                n.tag_name().name(),
                "lyric" | "tie" | "accidental" | "time-modification"
            )
        })
        || !(0.0..16.).contains(&(x(next[0])? - x(suspect)?))
    {
        return None;
    }
    let stop = suspect
        .descendants()
        .find(|n| n.has_tag_name("slur") && n.attribute("type") == Some("stop"))?;
    let start = previous.iter().flat_map(|n| n.descendants()).find(|n| {
        n.has_tag_name("slur")
            && n.attribute("type") == Some("start")
            && n.attribute("number") == stop.attribute("number")
    })?;
    let mut patch = vec![
        (suspect.range(), String::new()),
        (start.range(), String::new()),
    ];
    let center = state.centers[0]?;
    let inside = |x: f64| x > left as f64 && x < right as f64;
    if row.whole_heads.iter().any(|n| inside(n.x)) {
        return None;
    }
    let mut heads = row.stemmed.iter().filter(|n| inside(n.head.x));
    for (g, other) in groups.iter().zip(parallel) {
        let source = other[0];
        if (x(g[0])? - x(source)?).abs() > 4.
            || g.len() != other.len()
            || text(source, "type").is_none()
            || g[0].children().any(|n| n.has_tag_name("rest"))
                != source.children().any(|n| n.has_tag_name("rest"))
        {
            return None;
        }
        if crate::split::pitch(g[0]) >= 0 {
            let mut expected = g
                .iter()
                .map(|&n| crate::split::pitch(n))
                .collect::<Vec<_>>();
            let mut optical = vec![];
            for _ in g {
                let h = heads.next()?;
                let kind = match (h.open, h.beams) {
                    (true, _) => "half",
                    (false, 0) => "quarter",
                    (false, 1) => "eighth",
                    _ => return None,
                };
                if text(source, "type") != Some(kind)
                    || h.dotted != source.children().any(|n| n.has_tag_name("dot"))
                {
                    return None;
                }
                optical.push(h.head.step + center);
            }
            optical.sort_unstable();
            expected.sort_unstable();
            if optical != expected {
                return None;
            }
        }
        for &n in g {
            if ticks(n)? != ticks(source)? {
                patch.extend(crate::pulse::timing(n, source, ticks(source)?)?);
            }
        }
    }
    heads.next().is_none().then_some(patch)
}

// A dot next to a shared head may belong only to the sustained
// voice. Require a second stem, three beamed eighths, a matching
// continuation and the same excess in the independent voice offsets.
fn shared_beam(
    m: Node,
    rows: &[Row],
    state: &State,
    left: usize,
    right: usize,
) -> Option<Vec<crate::reconcile::Edit>> {
    if state.meter != Some((12, 8)) || rows.len() != 2 {
        return None;
    }
    let div = state.divisions?;
    if div == 0 || !div.is_multiple_of(4) {
        return None;
    }
    let end = div.checked_mul(6)?;
    let beat = end / 4;
    let extra = div / 4;
    let duration = |n: Node| text(n, "duration")?.parse::<u32>().ok();
    let notes: Vec<_> = m
        .children()
        .filter(|n| matches!(n.tag_name().name(), "note" | "backup" | "forward"))
        .collect();
    let first = notes
        .iter()
        .position(|&n| n.has_tag_name("note") && text(n, "staff") == Some("2"))?;
    let start = notes[first];
    let last = *notes.last()?;
    if text(start, "stem") != Some("up")
        || text(last, "stem") != Some("down")
        || text(last, "staff") != Some("2")
        || text(start, "type") != Some("eighth")
        || duration(start)? != 3 * extra
        || duration(last)? != div
        || crate::split::pitch(start) != crate::split::pitch(last)
        || text(start, "voice") == text(last, "voice")
        || !notes.get(first.checked_sub(1)?)?.has_tag_name("backup")
        || !notes[notes.len().checked_sub(2)?].has_tag_name("forward")
        || !notes[notes.len().checked_sub(3)?].has_tag_name("backup")
    {
        return None;
    }
    let beam = notes.get(first..first + 3)?;
    for (&n, kind) in beam.iter().zip(["begin", "continue", "end"]) {
        if text(n, "beam") != Some(kind)
            || text(n, "voice") != text(start, "voice")
            || (kind != "begin" && duration(n)? != div / 2)
        {
            return None;
        }
    }
    let row = &rows[1];
    let h = row
        .stemmed
        .iter()
        .find(|n| n.head.x > left as f64 && n.head.x < right as f64)?;
    if !h.both_stems || !h.dotted || h.head.step + state.centers[1]? != crate::split::pitch(start) {
        return None;
    }
    let mut corrections = vec![];
    let mut cursor = 0u32;
    let mut offsets = 0;
    for (k, &n) in notes.iter().enumerate() {
        let d = duration(n)?;
        let mut value = d;
        if n.has_tag_name("backup") {
            if d != cursor || (d != beat && d != end + extra) {
                return None;
            }
            value = d.min(end);
            cursor = 0;
        } else if n.has_tag_name("forward") {
            if cursor != 0 || d != beat + extra {
                return None;
            }
            offsets += 1;
            cursor = d;
            value = beat;
        } else if !n.children().any(|a| a.has_tag_name("chord")) {
            cursor = cursor.checked_add(d)?;
            if k == first {
                value = div / 2;
            }
        }
        if value != d {
            corrections.push((
                n.children().find(|a| a.has_tag_name("duration"))?.range(),
                format!("<duration>{value}</duration>"),
            ));
        }
    }
    if offsets != 2 {
        return None;
    }
    corrections.push((
        start.children().find(|c| c.has_tag_name("dot"))?.range(),
        String::new(),
    ));
    let f = notes[notes.len() - 2];
    let voice = text(last, "voice")?.parse::<usize>().ok()?;
    let pitch =
        crate::split::fragment(start.children().find(|n| n.has_tag_name("pitch"))?, vec![]).ok()?;
    let sustained = format!(
        "<note>{pitch}<duration>{beat}</duration><voice>{voice}</voice><type>quarter</type><dot/><stem>down</stem><staff>2</staff></note>"
    );
    corrections.retain(|(r, _)| !f.range().contains(&r.start));
    corrections.push((f.range(), sustained));
    Some(corrections)
}

// A missed dot can shorten both a note and the backup at the end of
// its voice. Rebuild the cursor only when all voices rewind to zero,
// and the printed pitches, chord dots and final meter agree.
fn compound_dots(
    m: Node,
    rows: &[Row],
    state: &State,
    left: usize,
    right: usize,
) -> Option<Vec<crate::reconcile::Edit>> {
    if state.meter != Some((12, 8))
        || m.descendants().any(|n| {
            matches!(
                n.tag_name().name(),
                "grace" | "time-modification" | "offset"
            )
        })
    {
        return None;
    }
    let div = state.divisions?;
    let end = div.checked_mul(6)?;
    let width = m.attribute("width")?.parse::<f64>().ok()?;
    let (mut old, mut new, mut old_max, mut new_max) = (0u32, 0u32, 0u32, 0u32);
    let mut patches = vec![];
    let mut changed = false;
    let mut last = None;
    for n in m
        .children()
        .filter(|n| matches!(n.tag_name().name(), "backup" | "forward" | "note"))
    {
        let d = n.children().find(|c| c.has_tag_name("duration"))?;
        let ticks = d.text()?.parse::<u32>().ok()?;
        let mut value = ticks;
        if n.has_tag_name("backup") {
            if old != ticks {
                return None;
            }
            value = new;
            old = 0;
            new = 0;
            last = None;
        } else if n.has_tag_name("forward") {
            // A later voice entering halfway through the bar can have
            // inherited the shorter offset from an undotted half.
            if old != 0 || ticks != div.checked_mul(2)? || !changed {
                return None;
            }
            value = end / 2;
            old = ticks;
            new = value;
            last = None;
        } else {
            let chord = n.children().any(|c| c.has_tag_name("chord"));
            let staff = text(n, "staff")
                .unwrap_or("1")
                .parse::<usize>()
                .ok()?
                .checked_sub(1)?;
            let row = rows.get(staff)?;
            if !n.children().any(|c| c.has_tag_name("dot"))
                && let Some(kind @ ("whole" | "half" | "quarter")) = text(n, "type")
                && n.children().any(|c| c.has_tag_name("pitch"))
            {
                let step = crate::split::pitch(n) - state.centers[staff]?;
                let x = n.attribute("default-x")?.parse::<f64>().ok()?;
                let close = |h: &Head| {
                    h.step == step
                        && h.x > left as f64
                        && h.x < right as f64
                        && ((h.x - right as f64) * 10. / row.gap + width - x).abs() < 25.
                };
                let dotted = if kind == "whole" {
                    row.whole_heads.iter().any(|h| h.whole_dot && close(h))
                } else {
                    row.stemmed.iter().any(|a| {
                        a.open == (kind == "half") && a.beams == 0 && a.dotted && close(&a.head)
                    })
                };
                if dotted {
                    if !ticks.is_multiple_of(2) {
                        return None;
                    }
                    value = ticks.checked_add(ticks / 2)?;
                    let t = n.children().find(|c| c.has_tag_name("type"))?.range().end;
                    patches.push((t..t, "<dot/>".to_owned()));
                    changed = true;
                }
            }
            if chord {
                if last != Some((ticks, value, staff)) {
                    return None;
                }
            } else {
                old = old.checked_add(ticks)?;
                new = new.checked_add(value)?;
                last = Some((ticks, value, staff));
            }
        }
        old_max = old_max.max(old);
        new_max = new_max.max(new);
        if ticks != value {
            patches.push((d.range(), format!("<duration>{value}</duration>")));
        }
    }
    (changed && old_max < end && new_max == end).then_some(patches)
}

fn meter_chord(
    m: Node,
    state: &State,
    at: f64,
    right: f64,
    gap: f64,
) -> Option<Vec<crate::reconcile::Edit>> {
    let width = m.attribute("width")?.parse::<f64>().ok()?;
    let (beats, unit) = state.meter?;
    let ticks = state
        .divisions?
        .checked_mul(beats)?
        .checked_mul(4)?
        .checked_div(unit)?;
    let nodes: Vec<_> = m
        .children()
        .filter(|n| matches!(n.tag_name().name(), "backup" | "forward" | "note"))
        .collect();
    let first = *nodes.first()?;
    let rest = *nodes.last()?;
    let backup = *nodes.get(nodes.len().checked_sub(2)?)?;
    if !backup.has_tag_name("backup")
        || !rest
            .children()
            .any(|n| n.has_tag_name("rest") && n.attribute("measure") == Some("yes"))
        || text(first, "staff")? != text(rest, "staff")?
    {
        return None;
    }
    let duration = |n: Node| text(n, "duration")?.parse::<u32>().ok();
    let full = ticks.checked_add(duration(first)?)?;
    if duration(backup)? != full || duration(rest)? != full {
        return None;
    }
    let chord = |n: Node| n.children().any(|c| c.has_tag_name("chord"));
    let size = 1 + nodes[1..].iter().take_while(|&&n| chord(n)).count();
    if !(2..=4).contains(&size) || size + 2 >= nodes.len() {
        return None;
    }
    let mut edits = vec![];
    for &n in &nodes[..size] {
        let x = right - (width - n.attribute("default-x")?.parse::<f64>().ok()?) * gap / 10.;
        if !x.is_finite()
            || (x - at).abs() > 1.4 * gap
            || text(n, "staff")? != text(rest, "staff")?
            || duration(n)? != duration(first)?
            || !n.children().any(|c| c.has_tag_name("pitch"))
            || n.children()
                .any(|c| c.has_tag_name("tie") || c.has_tag_name("lyric"))
        {
            return None;
        }
        edits.push((n.range(), String::new()));
    }
    let mut total = 0u32;
    for &n in &nodes[size..nodes.len() - 2] {
        if !n.has_tag_name("note") || text(n, "staff")? == text(rest, "staff")? {
            return None;
        }
        if !chord(n) {
            total = total.checked_add(duration(n)?)?;
        }
    }
    if total != ticks {
        return None;
    }
    for n in [backup, rest] {
        let d = n.children().find(|c| c.has_tag_name("duration"))?;
        edits.push((d.range(), format!("<duration>{ticks}</duration>")));
    }
    Some(edits)
}

fn spoken_edit(
    m: Node,
    row: &Row,
    state: &State,
    left: usize,
    right: usize,
) -> Option<crate::reconcile::Edit> {
    if state.meter != Some((12, 8)) || m.attribute("implicit") == Some("yes") {
        return None;
    }
    let div = state.divisions?;
    if div == 0 || div % 2 != 0 {
        return None;
    }
    let line = crate::spoken::read(row, left as f64, right as f64, state.centers[0]?)?;
    let mut xml = String::new();
    for e in line {
        let ticks = e.duration.checked_mul(div)? / 8;
        crate::musicxml::note(&mut xml, &e, 1, 1, false, 1, ticks);
    }
    let input = m.document().input_text();
    let range = m.range();
    let notes: Vec<_> = m.children().filter(|n| n.has_tag_name("note")).collect();
    if notes.len() > 1
        || m.children()
            .any(|n| n.has_tag_name("backup") || n.has_tag_name("forward"))
        || m.descendants()
            .any(|n| n.has_tag_name("lyric") || n.has_tag_name("tie"))
    {
        return None;
    }
    if let Some(n) = notes.first() {
        if text(*n, "duration")?.parse::<u32>().ok()? >= div.checked_mul(6)? {
            return None;
        }
        return Some((n.range(), xml));
    }
    if input[range.clone()].ends_with("/>") {
        return Some((range.end - 2..range.end, format!(">{xml}</measure>")));
    }
    let at = m
        .children()
        .find(|n| n.has_tag_name("barline") && n.attribute("location") != Some("left"))
        .map_or(range.end - "</measure>".len(), |n| n.range().start);
    Some((at..at, xml))
}

pub fn restore(
    xml: &str,
    layouts: &[Layout],
    meter: Option<(u32, u32)>,
    log: &mut Vec<Value>,
) -> Result<String> {
    let doc = Document::parse(xml)?;
    let mut edits = vec![];
    let parts: Vec<_> = doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("part"))
        .collect();
    let systems: Vec<_> = layouts
        .iter()
        .flat_map(|p| p.systems.iter().map(move |s| (p, s)))
        .collect();
    let counts: Vec<_> = parts
        .iter()
        .map(|p| {
            p.descendants()
                .filter(|n| n.has_tag_name("staves"))
                .filter_map(|n| n.text()?.parse::<usize>().ok())
                .max()
                .unwrap_or(1)
        })
        .collect();
    if counts.iter().any(|n| !(1..=2).contains(n)) {
        return Ok(xml.to_string());
    }
    let total = counts.iter().sum::<usize>();
    let mut offset = 0;
    for (part_idx, &part) in parts.iter().enumerate() {
        let mut state = State::default();
        let mut measure = 0;
        let groups = groups(part);
        if groups.len() != systems.len() {
            return Ok(xml.to_owned());
        }
        for (group, &(page, system)) in groups.iter().zip(&systems) {
            for (j, &m) in group.iter().enumerate() {
                state.attributes(m);
                measure += 1;
                if measure == 1 {
                    state.meter = meter.or(state.meter);
                }
                if system.last_staff + 1 - system.first_staff != total
                    || group.len() != system.bar_ends.len()
                {
                    continue;
                }
                let left = if j == 0 { 0 } else { system.bar_ends[j - 1] };
                let from = system.first_staff - 1 + offset;
                let rows = &page.staves[from..from + counts[part_idx]];
                if counts == [1, 1, 2] && part_idx < 2 {
                    if let Some(edit) =
                        duplicate_unison(m, &rows[0], &state, left, system.bar_ends[j])
                    {
                        edits.push(edit);
                        log.push(json!({"action":"remove duplicate tied chord member","measure":measure,"part_index":part_idx+1,"check":"chord spelling"}));
                        continue;
                    }
                    if let Some(patch) = overlapping_tie(m, &state) {
                        edits.extend(patch);
                        log.push(json!({"action":"remove tie between overlapping voices","measure":measure,"part_index":part_idx+1,"check":"phrasing"}));
                        continue;
                    }
                }
                if rows.len() == 2
                    && let Some(patch) =
                        trailing_graces(m, &rows[0], &state, left, system.bar_ends[j])
                {
                    edits.extend(patch);
                    log.push(json!({"action":"attach trailing grace notes to next measure","page":page.page,"measure":measure,"part_index":part_idx+1,"check":"grace pitches, accidentals and phrasing"}));
                    continue;
                }
                if counts == [1, 1, 2]
                    && part_idx < 2
                    && state.meter == Some((12, 8))
                    && let Some(peer) = parts[1 - part_idx]
                        .children()
                        .filter(|n| n.has_tag_name("measure"))
                        .nth(measure - 1)
                    && let Some(patch) =
                        slur_artifact(m, peer, &rows[0], &state, left, system.bar_ends[j])
                {
                    edits.extend(patch);
                    log.push(json!({"action":"reject hollow head on slur between repeated chords","page":page.page,"measure":measure,"part_index":part_idx+1,"check":"slurs and ties"}));
                    continue;
                }
                if let Some(patch) = shared_beam(m, rows, &state, left, system.bar_ends[j]) {
                    edits.extend(patch);
                    log.push(json!({"action":"separate shared beamed and sustained notes","page":page.page,"measure":measure,"part_index":part_idx+1,"check":"lower voice ties and onset"}));
                    continue;
                }
                if let Some(patch) = compound_dots(m, rows, &state, left, system.bar_ends[j]) {
                    edits.extend(patch);
                    log.push(json!({"action":"restore compound-meter dots from scan","page":page.page,"measure":measure,"part_index":part_idx+1,"check":"voice offsets and durations"}));
                    continue;
                }
                if rows.len() == 2
                    && let Some(&Some(at)) = system.meter_positions.get(j)
                    && let Some(patch) =
                        meter_chord(m, &state, at, system.bar_ends[j] as f64, rows[1].gap)
                {
                    edits.extend(patch);
                    log.push(json!({"action":"exclude chord overlapping time signature","measure":measure,"page":page.page,"part_index":part_idx+1,"check":"first piano attack"}));
                    continue;
                }
                if rows.len() == 1
                    && offset + 2 < total
                    && let Some(edit) = spoken_edit(m, &rows[0], &state, left, system.bar_ends[j])
                {
                    edits.push(edit);
                    log.push(json!({"action":"spoken rhythm from scan","page":page.page,"measure":measure,"part_index":part_idx+1,"check":"solo assignment, ties and playback"}));
                    continue;
                }
                if total == 6
                    && parts.len() == 5
                    && part_idx < 4
                    && rows.len() == 1
                    && let Some(edit) =
                        diamond_line(m, &rows[0], &state, (left, system.bar_ends[j]))
                {
                    edits.push(edit);
                    log.push(json!({"action":"diamond noteheads and rhythm from scan","measure":measure,"part_index":part_idx+1,"page":page.page,"check":"tuplets and lyrics"}));
                    continue;
                }
                if total == 6
                    && parts.len() == 5
                    && part_idx < 4
                    && rows.len() == 1
                    && let Some(edit) = vocal_line(m, &rows[0], &state, (left, system.bar_ends[j]))
                {
                    edits.push(edit);
                    log.push(json!({"action":"vocal rhythm and pitches from scan","measure":measure,"part_index":part_idx+1,"page":page.page,"check":"lyrics, phrasing and accidentals"}));
                    continue;
                }
                if let Some((pos, patch, count)) =
                    add_voices(m, rows, &state, (left, system.bar_ends[j]), &mut edits)
                {
                    edits.push((pos..pos, patch));
                    log.push(json!({"action":"whole notes from scan","page":page.page,"measure":measure,"part_index":part_idx+1,"notes":count,"check":"accidentals and voice"}));
                }
            }
        }
        offset += counts[part_idx];
    }
    replace(xml, edits)
}
