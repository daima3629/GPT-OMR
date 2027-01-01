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
