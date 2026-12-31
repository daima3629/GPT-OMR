//! Conservative edits for an existing partwise draft with known meter.
//! Never synthesize pitches, delete notes, or change the source file.
use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node};
use serde_json::json;
use std::{fs, ops::Range, path::Path};

fn value<'a>(node: Node<'a, '_>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.has_tag_name(tag))?
        .text()
        .map(str::trim)
}

type Edit = (Range<usize>, String);

fn repair_measure(m: Node, ticks: u32, body: &str, edits: &mut Vec<Edit>) -> Option<&'static str> {
    // Only single-stream measures with known voices and no mid-measure directives.
    let mut notes = vec![];
    for n in m.children().filter(Node::is_element) {
        match n.tag_name().name() {
            "note" => notes.push(n),
            "attributes" | "print" | "direction" if notes.is_empty() => {}
            "barline" => {}
            _ => return None,
        }
    }
    let first = *notes.first()?;
    if notes.len() == 1
        && first
            .children()
            .any(|n| n.has_tag_name("rest") && n.attribute("measure") == Some("yes"))
    {
        let dur = first.children().find(|c| c.has_tag_name("duration"))?;
        if dur.text()?.trim().parse::<u32>().ok()? != ticks {
            edits.push((dur.range(), format!("<duration>{ticks}</duration>")));
            return Some("measure rest duration");
        }
        return None;
    }
    if notes.len() < 3 || m.attribute("implicit") == Some("yes") {
        return None;
    }
    let mut sustained = None;
    let mut sum = 0u32;
    let mut moving = 0;
    for n in &notes {
        if value(*n, "voice") != Some("1")
            || value(*n, "staff").is_some()
            || n.children().any(|c| {
                matches!(
                    c.tag_name().name(),
                    "chord" | "grace" | "cue" | "time-modification"
                )
            })
        {
            return None;
        }
        let duration = value(*n, "duration")?.parse::<u32>().ok()?;
        if duration == ticks && n.children().any(|c| c.has_tag_name("pitch")) {
            if sustained.is_some() || value(*n, "type") != Some("whole") {
                return None;
            }
            sustained = Some(*n);
        } else {
            sum = sum.checked_add(duration)?;
            if n.children().any(|c| c.has_tag_name("pitch")) {
                if value(*n, "stem") != Some("up") {
                    return None;
                }
                moving += 1;
            }
        }
    }
    let whole = sustained?;
    if sum != ticks || moving < 2 {
        return None;
    }
    // A full-bar lower voice must be aligned near the first attack.
    let x = |n: Node| n.attribute("default-x").and_then(|s| s.parse::<f64>().ok());
    let start = x(*notes.iter().find(|&&n| n != whole)?)?;
    if (x(whole)? - start).abs() > 35. {
        return None;
    }
    let voice = whole.children().find(|n| n.has_tag_name("voice"))?;
    let range = whole.range();
    let mut inserted = body[range.clone()].to_owned();
    inserted.replace_range(
        voice.range().start - range.start..voice.range().end - range.start,
        "<voice>2</voice>",
    );
    let end = notes.last()?.range().end;
    edits.push((range, String::new()));
    edits.push((
        end..end,
        format!("<backup><duration>{ticks}</duration></backup>{inserted}"),
    ));
    Some("separate sustained lower voice")
}

pub fn fix(source: &str) -> Result<(String, Vec<serde_json::Value>)> {
    let start = source
        .find("<score-partwise")
        .context("Expected partwise MusicXML")?;
    let body = &source[start..];
    let tree = Document::parse(body)?;
    let mut edits = vec![];
    let mut changes = vec![];
    for part in tree
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("part"))
    {
        let mut divisions = None;
        let mut meter = None;
        let mut staves = 1;
        for (i, m) in part
            .children()
            .filter(|n| n.has_tag_name("measure"))
            .enumerate()
        {
            for attrs in m.children().filter(|n| n.has_tag_name("attributes")) {
                if let Some(d) = value(attrs, "divisions") {
                    divisions = d.parse::<u32>().ok();
                }
                if let Some(count) = value(attrs, "staves") {
                    staves = count.parse().unwrap_or(0);
                }
                for t in attrs.children().filter(|n| n.has_tag_name("time")) {
                    meter = value(t, "beats")
                        .zip(value(t, "beat-type"))
                        .and_then(|(b, u)| crate::audit::meter(&format!("{b}/{u}")).ok());
                }
            }
            if staves != 1 {
                continue;
            }
            if let (Some(d), Some((b, u))) = (divisions, meter)
                && let Some(product) = d.checked_mul(4 * b)
                && product > 0
                && product % u == 0
                && let Some(action) = repair_measure(m, product / u, body, &mut edits)
            {
                changes.push(json!({"measure":i+1,"part":part.attribute("id"),"action":action}));
            }
        }
    }
    let mut cleaned = body.to_owned();
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    for (range, text) in edits {
        cleaned.replace_range(range, &text);
    }
    Document::parse(&cleaned)?;
    Ok((format!("{}{}", &source[..start], cleaned), changes))
}

pub fn run(path: &Path) -> Result<()> {
    let (xml, changes) = fix(&fs::read_to_string(path)?)?;
    let out = path.with_extension("repaired.musicxml");
    let report = path.with_extension("repairs.json");
    ensure!(
        !out.exists() && !report.exists(),
        "Repair outputs already exist. Move them before retrying."
    );
    fs::write(&out, xml)?;
    fs::write(&report, serde_json::to_vec_pretty(&changes)?)?;
    println!(
        "{} ({} edits, review before use)",
        out.display(),
        changes.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_split_when_both_voices_fit() {
        let moving = r#"<note default-x="10"><pitch/><duration>2</duration><voice>1</voice><stem>up</stem></note>"#;
        let whole = r#"<note default-x="20"><pitch/><duration>4</duration><voice>1</voice><type>whole</type></note>"#;
        let source = format!(
            "<score-partwise><part><measure><attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>{moving}{whole}{moving}</measure></part></score-partwise>"
        );
        let (xml, changes) = super::fix(&source).unwrap();
        assert_eq!(changes.len(), 1);
        assert!(xml.contains("<backup><duration>4</duration></backup>"));
        assert!(xml.contains("<voice>2</voice>"));
        assert!(super::fix(&xml).unwrap().1.is_empty());
        assert!(
            super::fix(&source.replace(">2</duration>", ">1</duration>"))
                .unwrap()
                .1
                .is_empty()
        );
    }
}
