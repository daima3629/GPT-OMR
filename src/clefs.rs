//! Check suspicious G-to-F changes at the start of a piano system.
use crate::{
    reconcile::{Edit, groups, replace, text},
    scan::Layout,
};
use anyhow::Result;
use roxmltree::{Document, Node};
use serde_json::{Value, json};

fn transpose(n: Node, key: i32, shift: i32, edits: &mut Vec<Edit>) -> Option<()> {
    let p = n.children().find(|c| c.has_tag_name("pitch"))?;
    let index = "CDEFGAB".find(text(p, "step")?)? as i32;
    let octave = text(p, "octave")?.parse::<u8>().ok()?;
    let pos = i32::from(octave) * 7 + index + shift;
    if !(0..70).contains(&pos) {
        return None;
    }
    let step = crate::recognition::step(pos);
    let alt = if text(n, "accidental").is_some() {
        text(p, "alter").unwrap_or("0").parse::<i32>().ok()?
    } else {
        crate::keys::alter(step, key)
    };
    let change = if alt == 0 {
        String::new()
    } else {
        format!("<alter>{alt}</alter>")
    };
    edits.push((
        p.range(),
        format!(
            "<pitch><step>{step}</step>{change}<octave>{}</octave></pitch>",
            pos / 7
        ),
    ));
    Some(())
}

fn center(c: Node) -> Option<i32> {
    if text(c, "clef-octave-change").is_some() {
        return None;
    }
    let base = match text(c, "sign")? {
        "G" => 32,
        "F" => 24,
        _ => return None,
    };
    let line = text(c, "line")?.parse::<i32>().ok()?;
    (1..=5).contains(&line).then_some(base + 2 * (3 - line))
}

// A row of cancellation naturals may be decoded as simultaneous clef
// changes. Require a matching optical key on the next system, plus a
// return to each previous clef before changing any of the parts.
fn cancellations(parts: &[Node], index: usize, bar: usize, key: i32) -> Option<Vec<Edit>> {
    let mut patch = vec![];
    for &part in parts {
        let lines = groups(part);
        let tail = lines.get(index)?.get(bar..)?;
        let clef = |c: &Node| c.has_tag_name("clef") && c.attribute("number").unwrap_or("1") == "1";
        let previous = lines[..index]
            .iter()
            .flatten()
            .chain(&lines[index][..bar])
            .flat_map(|m| m.descendants())
            .rfind(clef)?;
        let cur = tail[0].descendants().find(clef)?;
        let next = lines.get(index + 1)?.first()?.descendants().find(clef)?;
        let shift = center(previous)? - center(cur)?;
        if shift == 0
            || center(next)? != center(previous)?
            || tail[0]
                .descendants()
                .find(|n| n.has_tag_name("key"))
                .and_then(|n| text(n, "fifths"))?
                .parse::<i32>()
                .ok()?
                != key
            || tail
                .iter()
                .flat_map(|m| m.descendants())
                .filter(clef)
                .count()
                != 1
        {
            return None;
        }
        patch.push((cur.range(), String::new()));
        for n in tail.iter().flat_map(|m| m.children()).filter(|n| {
            n.has_tag_name("note")
                && text(*n, "staff").unwrap_or("1") == "1"
                && n.children().any(|p| p.has_tag_name("pitch"))
        }) {
            if n.range().start < cur.range().end {
                return None;
            }
            transpose(n, key, shift, &mut patch)?;
        }
    }
    Some(patch)
}

pub fn check(xml: &str, layouts: &[Layout], log: &mut Vec<Value>) -> Result<String> {
    let doc = Document::parse(xml)?;
    let parts: Vec<_> = doc
        .root_element()
        .children()
        .filter(|p| p.has_tag_name("part"))
        .collect();
    let Some(piano) = parts.last() else {
        return Ok(xml.into());
    };
    if !piano
        .descendants()
        .any(|n| n.has_tag_name("staves") && n.text() == Some("2"))
    {
        return Ok(xml.into());
    }
    let bars = groups(*piano);
    let systems: Vec<_> = layouts
        .iter()
        .flat_map(|p| p.systems.iter().map(move |s| (p, s)))
        .collect();
    if systems.len() != bars.len() {
        return Ok(xml.into());
    }
    let mut edits = vec![];
    let mut treble = false;
    let mut key = 0;
    for (i, group) in bars.iter().enumerate() {
        let (page, system) = systems[i];
        if parts.len() == 3
            && system.last_staff - system.first_staff == 3
            && let Some((j, Some(value))) = system
                .signatures
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, v)| v.is_some())
            && systems.get(i + 1).and_then(|(_, s)| s.signatures.first()) == Some(&Some(*value))
            && let Some(patch) = cancellations(&parts, i, j, *value)
        {
            edits.extend(patch);
            log.push(json!({"action":"retain clefs at key cancellation","page":page.page,"system_index":i+1,"check":"accidentals and octaves"}));
            key = *value;
            continue;
        }
        let candidate = treble
            && system.last_staff - system.first_staff == parts.len()
            && page.staves[system.last_staff - 2].treble_clef
            && group.len() == system.bar_ends.len();
        let mut patch = vec![];
        let mut change = false;
        let mut valid = true;
        for (j, m) in group.iter().enumerate() {
            for n in m.children().filter(Node::is_element) {
                if n.has_tag_name("attributes") {
                    for a in n
                        .children()
                        .filter(|c| c.attribute("number").unwrap_or("1") == "1")
                    {
                        if a.has_tag_name("key") {
                            key = text(a, "fifths").and_then(|s| s.parse().ok()).unwrap_or(0);
                        }
                        if a.has_tag_name("clef") {
                            if change {
                                valid = false
                            }
                            treble = text(a, "sign") == Some("G")
                                && text(a, "line") == Some("2")
                                && text(a, "clef-octave-change").is_none();
                            if candidate
                                && j == 0
                                && text(a, "sign") == Some("F")
                                && text(a, "line") == Some("4")
                                && text(a, "clef-octave-change").is_none()
                                && !n.prev_siblings().any(|s| s.has_tag_name("note"))
                            {
                                patch.push((a.range(), String::new()));
                                change = true;
                            }
                        }
                    }
                } else if change
                    && n.has_tag_name("note")
                    && text(n, "staff") == Some("1")
                    && n.children().any(|c| c.has_tag_name("pitch"))
                    && transpose(n, key, 12, &mut patch).is_none()
                {
                    valid = false;
                }
            }
        }
        // Do not propagate a guess to unseen systems.
        let terminated = bars.get(i + 1).is_none_or(|b| {
            b[0].descendants()
                .any(|n| n.has_tag_name("clef") && n.attribute("number") == Some("1"))
        });
        if change && valid && terminated {
            treble = true;
            edits.extend(patch);
            log.push(json!({"action":"retain treble clef from scan","system_index":i+1,"page":page.page,"check":"upper piano pitches"}));
        }
    }
    replace(xml, edits)
}
