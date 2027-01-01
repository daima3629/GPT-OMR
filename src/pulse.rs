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

fn extent(bar: &Bar) -> Option<u32> {
    if bar.div == 0 || bar.m.attribute("implicit") == Some("yes") {
        return None;
    }
    let mut cursor = 0u32;
    let mut peak = 0;
    let mut onset = 0u32;
    for n in bar.m.children().filter(Node::is_element) {
        match n.tag_name().name() {
            "backup" => cursor = cursor.checked_sub(ticks(n)?)?,
            "forward" => cursor = cursor.checked_add(ticks(n)?)?,
            "note" if child(n, "grace").is_none() => {
                if child(n, "chord").is_some() {
                    peak = peak.max(onset.checked_add(ticks(n)?)?);
                } else {
                    onset = cursor;
                    cursor = cursor.checked_add(ticks(n)?)?;
                }
            }
            _ => {}
        }
        peak = peak.max(cursor);
    }
    Some(peak)
}

fn infer(parts: &[Vec<Bar>], start: usize, end: usize) -> Option<(u32, u32)> {
    if end - start < 4 {
        return None;
    }
    let mut votes = [0usize; 7];
    let (mut dotted, mut plain) = (0, 0);
    for p in parts {
        for b in &p[start..end] {
            let Some(d) = b.length.or_else(|| extent(b)) else {
                continue;
            };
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
        6 if dotted >= 2 => Some((12, 8)),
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

// Correct a single missing beam after a dotted value, or a complete
// tuplet mistakenly interpreted as straight notes (and vice versa).
// A partial correction that still leaves the bar short is never accepted.
fn rhythm_group(bar: &Bar, expected: u32) -> Option<(Vec<Edit>, &'static str)> {
    let actual = bar.length?;
    let mut patches = vec![];
    if actual > expected {
        for pair in bar.notes.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            if child(a, "dot").is_none()
                || child(b, "dot").is_some()
                || child(a, "time-modification").is_some()
                || child(b, "time-modification").is_some()
                || text(a, "type") != text(b, "type")
                || x(b)? <= x(a)?
            {
                continue;
            }
            let short = match text(b, "type")? {
                "eighth" => "16th",
                "quarter" => "eighth",
                "16th" => "32nd",
                _ => continue,
            };
            let d = actual - expected;
            if ticks(a)? != d.checked_mul(3)? || ticks(b)? != d.checked_mul(2)? {
                continue;
            }
            patches.push(vec![
                (
                    child(b, "duration")?.range(),
                    format!("<duration>{d}</duration>"),
                ),
                (child(b, "type")?.range(), format!("<type>{short}</type>")),
            ]);
        }
        if patches.len() == 1 {
            return Some((patches.pop()?, "dotted pair"));
        }
    }
    let mut changes = vec![];
    if expected > actual && bar.notes.len() >= 3 {
        let mut count = 0;
        let mut added = 0u32;
        for &n in &bar.notes {
            if let Some(t) = child(n, "time-modification") {
                if text(t, "actual-notes") != Some("3")
                    || text(t, "normal-notes") != Some("2")
                    || ticks(n)? % 2 != 0
                {
                    return None;
                }
                let d = ticks(n)?;
                added = added.checked_add(d / 2)?;
                changes.push((t.range(), String::new()));
                changes.push((
                    child(n, "duration")?.range(),
                    format!("<duration>{}</duration>", d.checked_add(d / 2)?),
                ));
                for nt in n.descendants().filter(|c| c.has_tag_name("tuplet")) {
                    changes.push((nt.range(), String::new()));
                }
                count += 1;
            }
        }
        if count >= 2 && expected - actual == added {
            return Some((changes, "discard spurious tuplet ratio"));
        }
    }
    if actual > expected
        && bar
            .notes
            .iter()
            .any(|&n| child(n, "time-modification").is_some())
    {
        let mut candidates = vec![];
        for start in 0..bar.notes.len() {
            let mut span = 0u32;
            for (offset, &n) in bar.notes[start..].iter().enumerate() {
                if child(n, "time-modification").is_some()
                    || child(n, "dot").is_some()
                    || ticks(n)? % 3 != 0
                {
                    break;
                }
                span = span.checked_add(ticks(n)?)?;
                if span > bar.div * 3 / 2 {
                    break;
                }
                if offset > 0 && span * 2 == bar.div * 3 && span / 3 == actual - expected {
                    candidates.push(start..start + offset + 1);
                }
            }
        }
        if candidates.len() == 1 {
            for &n in &bar.notes[candidates.pop()?] {
                let pos = child(n, "accidental")
                    .or_else(|| child(n, "type"))?
                    .range()
                    .end;
                changes.push((pos..pos,"<time-modification><actual-notes>3</actual-notes><normal-notes>2</normal-notes></time-modification>".into()));
                changes.push((
                    child(n, "duration")?.range(),
                    format!("<duration>{}</duration>", ticks(n)? / 3 * 2),
                ));
            }
            return Some((changes, "complete triplet group"));
        }
    }
    None
}

// A complete polyphonic accompaniment gives us a mapping between printed
// attack columns and ticks, even when the rhythms on the two staves differ.
fn columns(bar: &Bar, expected: u32) -> Option<Vec<(f64, u32)>> {
    if extent(bar)? != expected {
        return None;
    }
    let mut clock = 0u32;
    let mut result = vec![];
    for n in bar.m.children().filter(Node::is_element) {
        match n.tag_name().name() {
            "backup" => clock = clock.checked_sub(ticks(n)?)?,
            "forward" => clock = clock.checked_add(ticks(n)?)?,
            "note" if child(n, "chord").is_none() && child(n, "grace").is_none() => {
                if let Some(u) = x(n)
                    && !child(n, "rest").is_some_and(|r| r.attribute("measure") == Some("yes"))
                {
                    result.push((u, clock));
                }
                clock = clock.checked_add(ticks(n)?)?;
            }
            _ => {}
        }
    }
    Some(result)
}

// Repair just one discrepancy, and only if every onset is independently
// corroborated. Preserve a missing interval as a forward, not a new pitch.
fn fit_columns(
    bar: &Bar,
    expected: u32,
    anchors: &[(f64, u32)],
) -> Option<(Vec<Edit>, &'static str)> {
    if bar.div == 0
        || bar.m.attribute("implicit") == Some("yes")
        || extent(bar)? == expected
        || bar
            .m
            .children()
            .any(|n| n.has_tag_name("backup") || n.has_tag_name("forward"))
        || bar
            .notes
            .iter()
            .any(|&n| child(n, "grace").is_some() || child(n, "time-modification").is_some())
    {
        return None;
    }
    let mut groups: Vec<(u32, Vec<Node>)> = vec![];
    for &n in &bar.notes {
        if child(n, "chord").is_some() {
            let (_, notes) = groups.last_mut()?;
            if ticks(notes[0])? != ticks(n)? {
                return None;
            }
            notes.push(n);
        } else {
            let px = x(n)?;
            let mut votes = anchors
                .iter()
                .filter(|(u, _)| (u - px).abs() <= 5.)
                .map(|&(_, t)| t);
            let pos = votes.next()?;
            if votes.any(|v| v != pos) {
                return None;
            }
            groups.push((pos, vec![n]));
        }
    }
    if groups.len() < 3 || groups[0].0 != 0 {
        return None;
    }
    let mut fix = None;
    for (idx, (at, notes)) in groups.iter().enumerate() {
        let end = groups.get(idx + 1).map_or(expected, |g| g.0);
        let span = end.checked_sub(*at)?;
        let d = ticks(notes[0])?;
        if d == span {
            continue;
        }
        if fix.is_some() || span == 0 {
            return None;
        }
        if span == d * 2
            && d * 2 == bar.div
            && idx + 1 < groups.len()
            && child(notes[0], "beam").is_some()
            && child(notes[0], "pitch").is_some()
        {
            let pos = notes.last()?.range().end;
            fix = Some((
                vec![(
                    pos..pos,
                    format!("<forward><duration>{d}</duration></forward>"),
                )],
                "gap between beamed notes",
            ));
        } else {
            let (kind, dot) = match (
                span.checked_mul(4)? / bar.div,
                span.checked_mul(4)? % bar.div,
            ) {
                (1, 0) => ("16th", false),
                (2, 0) => ("eighth", false),
                (3, 0) => ("eighth", true),
                (4, 0) => ("quarter", false),
                (6, 0) => ("quarter", true),
                (8, 0) => ("half", false),
                (12, 0) => ("half", true),
                _ => return None,
            };
            if span.max(d) > span.min(d) * 2 {
                return None;
            }
            let mut edits = vec![];
            for &note in notes {
                let ty = child(note, "type")?;
                let dur = child(note, "duration")?;
                if child(note, "beam").is_some() && span >= bar.div {
                    return None;
                }
                edits.push((dur.range(), format!("<duration>{span}</duration>")));
                edits.push((
                    ty.range(),
                    format!("<type>{kind}</type>{}", if dot { "<dot/>" } else { "" }),
                ));
                for n in note.children().filter(|c| c.has_tag_name("dot")) {
                    edits.push((n.range(), String::new()));
                }
            }
            fix = Some((edits, "duration from aligned columns"));
        }
    }
    fix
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
            let num = bar.div * 4 * beats;
            let expected = num / unit;
            if unit == 8
                && beats.is_multiple_of(3)
                && bar.div > 0
                && num.is_multiple_of(unit)
                && extent(bar).is_some_and(|d| d.abs_diff(expected) <= bar.div && d != expected)
            {
                let anchors: Vec<_> = parts
                    .iter()
                    .filter(|q| q[j].div == bar.div)
                    .filter_map(|q| columns(&q[j], expected))
                    .flatten()
                    .collect();
                if let Some((changes, action)) = fit_columns(bar, expected, &anchors) {
                    edits.extend(changes);
                    log.push(json!({"action":action,"measure":j+1,"part_index":i+1,"check":"verify rhythm against scan"}));
                    continue;
                }
            }
            let Some(length) = bar.length else { continue };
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
            } else if let Some((changes, reason)) = rhythm_group(bar, expected) {
                edits.extend(changes);
                log.push(json!({"action":reason,"measure":j+1,"part_index":i+1}));
            }
        }
    }
    replace(xml, edits)
}

#[cfg(test)]
mod tests {
    #[test]
    fn infer_from_chords_and_backups_without_counting_them_twice() {
        let note = "<note><pitch/><duration>3</duration><type>quarter</type><dot/></note>";
        let chord = note.replace("<pitch/>", "<chord/><pitch/>");
        let notes = format!("{note}{chord}").repeat(4);
        let m = format!(
            "<measure><attributes><divisions>2</divisions></attributes>{notes}<backup><duration>12</duration></backup>{notes}</measure>"
        );
        let part = format!("<part>{}</part>", m.repeat(4));
        let xml = format!("<score-partwise>{part}{part}</score-partwise>");
        let result = super::refine(&xml, None, &mut vec![]).unwrap();
        assert_eq!(
            result
                .matches("<beats>12</beats><beat-type>8</beat-type>")
                .count(),
            2
        );
        assert_eq!(super::refine(&xml, Some((6, 4)), &mut vec![]).unwrap(), xml);
    }

    #[test]
    fn compound_meter_can_align_chords_against_two_voices() {
        let note = |x, d| {
            format!(
                r#"<note default-x="{x}"><pitch/><duration>{d}</duration><type>quarter</type></note>"#
            )
        };
        let a = note(10, 2);
        let b = note(30, 2);
        let c = note(50, 1);
        let chord = a.replace("<pitch/>", "<chord/><pitch/>");
        let target = format!("{a}{chord}{b}{c}");
        let source = format!("{}{}{}", note(10, 3), b, c);
        let head = "<part><measure><attributes><divisions>2</divisions></attributes>";
        let xml = format!(
            "<score-partwise>{head}{target}</measure></part>{head}{source}<backup><duration>6</duration></backup>{source}</measure></part></score-partwise>"
        );
        let fixed = super::refine(&xml, Some((6, 8)), &mut vec![]).unwrap();
        assert_eq!(fixed.matches("<dot/>").count(), 2);
        let conflict = xml.replacen(&source, &format!("{a}{}{c}", note(30, 3)), 1);
        assert_eq!(
            super::refine(&conflict, Some((6, 8)), &mut vec![]).unwrap(),
            conflict
        );
    }
    #[test]
    fn single_missing_beam_after_dotted_note() {
        let part = r#"<part><measure><attributes><divisions>4</divisions></attributes>
        <note default-x="8"><pitch/><duration>3</duration><type>eighth</type><dot/></note>
        <note default-x="22"><pitch/><duration>2</duration><type>eighth</type></note></measure></part>"#;
        let xml = format!("<score-partwise>{part}{part}</score-partwise>");
        let fixed = super::refine(&xml, Some((1, 4)), &mut vec![]).unwrap();
        assert_eq!(
            fixed
                .matches("<duration>1</duration><type>16th</type>")
                .count(),
            2
        );
    }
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
