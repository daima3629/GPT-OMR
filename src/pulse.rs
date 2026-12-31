//! Match note attacks across staves. Only borrow timing from complete
//! measures, never pitches, lyrics, or articulation.
use crate::reconcile::{Edit, replace, text};
use anyhow::Result;
use roxmltree::{Document, Node};
use serde_json::{Value, json};

#[derive(Clone)]
struct Bar<'a, 'b> {
    m: Node<'a, 'b>,
    div: u32,
    notes: Vec<Node<'a, 'b>>,
    length: Option<u32>,
    time: Option<(u32, u32)>,
}
fn ticks(n: Node) -> Option<u32> {
    text(n, "duration")?.parse::<u32>().ok().filter(|&d| d > 0)
}
fn x(n: Node) -> Option<f64> {
    n.attribute("default-x")?.parse().ok()
}

fn child<'a, 'b>(n: Node<'a, 'b>, tag: &str) -> Option<Node<'a, 'b>> {
    n.children().find(|c| c.has_tag_name(tag))
}
fn bars<'a, 'b>(p: Node<'a, 'b>) -> Vec<Bar<'a, 'b>> {
    let mut div = 0;
    p.children()
        .filter(|n| n.has_tag_name("measure"))
        .map(|m| {
            let mut notes = vec![];
            let mut length = Some(0u32);
            let mut time = None;
            for n in m.children().filter(Node::is_element) {
                match n.tag_name().name() {
                    "attributes" => {
                        if let Some(d) = text(n, "divisions") {
                            div = d
                                .parse()
                                .ok()
                                .filter(|&v| v > 0 && v < 1000000)
                                .unwrap_or(0);
                            if !notes.is_empty() {
                                length = None;
                            }
                        }
                        if let Some(t) = child(n, "time") {
                            time = text(t, "beats")
                                .zip(text(t, "beat-type"))
                                .and_then(|(b, u)| crate::audit::meter(&format!("{b}/{u}")).ok());
                        }
                    }
                    "note" => {
                        if child(n, "chord").is_some() || child(n, "grace").is_some() {
                            length = None;
                        }
                        length = length.and_then(|v| v.checked_add(ticks(n)?));
                        notes.push(n);
                    }
                    "backup" | "forward" => length = None,
                    _ => {}
                }
            }
            if div == 0 || m.attribute("implicit") == Some("yes") || notes.is_empty() {
                length = None;
            }
            Bar {
                m,
                div,
                notes,
                length,
                time,
            }
        })
        .collect()
}

fn infer(parts: &[Vec<Bar>], start: usize, end: usize) -> Option<(u32, u32)> {
    if end - start < 4 {
        return None;
    }
    let mut votes = [0usize; 7];
    let (mut dotted, mut plain) = (0, 0);
    for p in parts {
        for b in &p[start..end] {
            let Some(d) = b.length else { continue };
            if !b.notes.iter().any(|&n| child(n, "pitch").is_some()) {
                continue;
            }
            let q = d / b.div;
            if q <= 6 && d.is_multiple_of(b.div) {
                votes[q as usize] += 1
            } else {
                votes[0] += 1
            }
            for &n in &b.notes {
                if text(n, "type") == Some("quarter") {
                    if child(n, "dot").is_some() {
                        dotted += 1
                    } else {
                        plain += 1
                    }
                }
            }
        }
    }
    let (q, count) = votes.iter().enumerate().max_by_key(|&(_, v)| v)?;
    if *count < 8 || *count * 3 < votes.iter().sum::<usize>() * 2 {
        return None;
    }
    match q {
        3 if dotted >= 4 && dotted > plain => Some((6, 8)),
        2..=4 => Some((q as u32, 4)),
        6 if dotted >= 3 => Some((12, 8)),
        _ => None,
    }
}

fn timing(n: Node, source: Node, duration: u32) -> Option<Vec<Edit>> {
    let mut edits = vec![];
    let dur = child(n, "duration")?;
    edits.push((dur.range(), format!("<duration>{duration}</duration>")));
    let ty = child(n, "type")?;
    let name = text(source, "type")?;
    if !matches!(
        name,
        "whole" | "half" | "quarter" | "eighth" | "16th" | "32nd" | "64th"
    ) {
        return None;
    }
    let dots = source.children().filter(|c| c.has_tag_name("dot")).count();
    if dots > 2 {
        return None;
    }
    edits.push((
        ty.range(),
        format!("<type>{name}</type>{}", "<dot/>".repeat(dots)),
    ));
    for c in n.children().filter(|c| {
        c.has_tag_name("dot") || c.has_tag_name("time-modification") || c.has_tag_name("tuplet")
    }) {
        edits.push((c.range(), String::new()));
    }
    for c in n.descendants().filter(|c| c.has_tag_name("tuplet")) {
        edits.push((c.range(), String::new()));
    }
    if let Some(t) = child(source, "time-modification") {
        let pos = child(n, "accidental").unwrap_or(ty).range().end;
        let a = text(t, "actual-notes")?.parse::<u32>().ok()?;
        let b = text(t, "normal-notes")?.parse::<u32>().ok()?;
        if a != 3 || b != 2 {
            return None;
        }
        edits.push((pos..pos,format!("<time-modification><actual-notes>{a}</actual-notes><normal-notes>{b}</normal-notes></time-modification>")));
    }
    if matches!(name, "whole" | "half" | "quarter") {
        for beam in n.children().filter(|c| c.has_tag_name("beam")) {
            edits.push((beam.range(), String::new()));
        }
    }
    Some(edits)
}

fn template(target: &Bar, other: &Bar, expected: u32) -> Option<Vec<Edit>> {
    if target.notes.len() < 2
        || target.notes.len() != other.notes.len()
        || u64::from(other.length?) * u64::from(target.div)
            != u64::from(expected) * u64::from(other.div)
    {
        return None;
    }
    let mut changes = vec![];
    for (&n, &s) in target.notes.iter().zip(&other.notes) {
        if (x(n)? - x(s)?).abs() > 4. || child(n, "pitch").is_some() != child(s, "pitch").is_some()
        {
            return None;
        }
        let d = u64::from(ticks(s)?) * u64::from(target.div);
        if !d.is_multiple_of(u64::from(other.div)) {
            return None;
        }
        let d = u32::try_from(d / u64::from(other.div)).ok()?;
        if d != ticks(n)? {
            if d.max(ticks(n)?) > d.min(ticks(n)?).saturating_mul(2) {
                return None;
            }
            changes.extend(timing(n, s, d)?);
        }
    }
    Some(changes)
}

fn time_tag(m: Node, meter: (u32, u32)) -> Option<Edit> {
    let (b, u) = meter;
    let xml = format!("<time><beats>{b}</beats><beat-type>{u}</beat-type></time>");
    let Some(attr) = child(m, "attributes") else {
        let pos = m
            .children()
            .find(|n| n.is_element() && !n.has_tag_name("print"))?
            .range()
            .start;
        return Some((pos..pos, format!("<attributes>{xml}</attributes>")));
    };
    if let Some(old) = child(attr, "time") {
        return Some((old.range(), xml));
    }
    let pos = attr
        .children()
        .filter(Node::is_element)
        .take_while(|n| {
            matches!(
                n.tag_name().name(),
                "footnote" | "level" | "divisions" | "key"
            )
        })
        .last()?
        .range()
        .end;
    Some((pos..pos, xml))
}

pub fn refine(xml: &str, initial: Option<(u32, u32)>, log: &mut Vec<Value>) -> Result<String> {
    let doc = Document::parse(xml)?;
    let parts: Vec<_> = doc
        .root_element()
        .children()
        .filter(|p| p.has_tag_name("part"))
        .map(bars)
        .collect();
    if parts.len() < 2 || parts.iter().any(|p| p.len() != parts[0].len()) {
        return Ok(xml.to_owned());
    }
    let len = parts[0].len();
    let mut edits = vec![];
    let mut meter = None;
    for j in 0..len {
        if let Some(t) = parts.iter().find_map(|p| p[j].time) {
            meter = Some(t);
        }
        if j == 0 {
            meter = initial.or(meter);
        }
        let key_change = parts
            .iter()
            .filter(|p| {
                let key = |bar: &Bar| {
                    bar.m
                        .descendants()
                        .find(|n| n.has_tag_name("fifths"))
                        .and_then(|n| n.text()?.trim().parse::<i32>().ok())
                };
                key(&p[j]).is_some_and(|v| v != p[..j].iter().rev().find_map(key).unwrap_or(0))
            })
            .count()
            * 2
            > parts.len();
        let next = (j + 1..len.min(j + 17)).find(|&k| parts.iter().any(|p| p[k].time.is_some()));
        if ((j == 0 && initial.is_none())
            || (j > 0 && key_change && next.is_some() && parts.iter().all(|p| p[j].time.is_none())))
            && let Some(t) = infer(&parts, j, next.unwrap_or(len.min(j + 16)))
            && meter.is_none_or(|(b, u)| b * t.1 != t.0 * u)
            && let Some(tags) = parts
                .iter()
                .map(|p| time_tag(p[j].m, t))
                .collect::<Option<Vec<_>>>()
        {
            edits.extend(tags);
            meter = Some(t);
            log.push(json!({"action":"infer time signature","measure":j+1,"meter":t,"check":"beat grouping"}));
        }
        let Some((beats, unit)) = meter else { continue };
        for (i, p) in parts.iter().enumerate() {
            let bar = &p[j];
            let Some(length) = bar.length else { continue };
            let num = bar.div * 4 * beats;
            let expected = num / unit;
            if length == expected || !num.is_multiple_of(unit) {
                continue;
            }
            if bar.notes.len() == 1
                && child(bar.notes[0], "rest")
                    .is_some_and(|r| r.attribute("measure") == Some("yes"))
            {
                if let Some(d) = child(bar.notes[0], "duration") {
                    edits.push((d.range(), format!("<duration>{expected}</duration>")));
                    log.push(json!({"action":"measure rest","measure":j+1,"part_index":i+1}));
                }
                continue;
            }
            let mut candidates = parts
                .iter()
                .enumerate()
                .filter_map(|(k, q)| Some((k, template(bar, &q[j], expected)?)));
            if let Some((k, changes)) = candidates.next()
                && candidates.all(|(_, c)| c == changes)
            {
                edits.extend(changes);
                log.push(json!({"action":"aligned rhythm","measure":j+1,"part_index":i+1,"template_part":k+1}));
            }
        }
    }
    replace(xml, edits)
}

#[cfg(test)]
mod tests {
    #[test]
    fn correct_dots_only_for_matching_attacks() {
        let part = |x, d, dot: &str| {
            format!(
                r#"<part><measure><attributes><divisions>2</divisions></attributes>
        <note default-x="10"><pitch/><duration>{d}</duration><type>quarter</type>{dot}</note>
        <note default-x="{x}"><pitch/><duration>1</duration><type>eighth</type></note>
        </measure></part>"#
            )
        };
        let mut log = vec![];
        let score = format!(
            "<score-partwise>{}{}{}</score-partwise>",
            part(45, 3, "<dot/>"),
            part(46, 2, ""),
            part(63, 2, "")
        );
        let fixed = super::refine(&score, Some((2, 4)), &mut log).unwrap();
        assert_eq!(fixed.matches("<dot/>").count(), 2);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0]["part_index"], 2);
    }
}
