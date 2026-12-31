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
        let ticks = self.divisions?.checked_mul(4)?;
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
            if let Some(a) = h.accidental {
                let sign = match a {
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
    let ticks = state.divisions?.checked_mul(4)?;
    if beats != unit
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
