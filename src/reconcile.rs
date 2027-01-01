//! Align scan systems to an existing MusicXML transcription. Never consult
//! a reference score during conversion. Keep the original draft intact.
use crate::{audit, scan::Layout};
use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node};
use serde_json::{Value, json};
use std::{fs, ops::Range, path::Path};

pub type Edit = (Range<usize>, String);
pub fn text<'a>(n: Node<'a, '_>, tag: &str) -> Option<&'a str> {
    n.children()
        .find(|x| x.has_tag_name(tag))?
        .text()
        .map(str::trim)
}

pub fn replace(source: &str, mut changes: Vec<Edit>) -> Result<String> {
    changes.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(source.len());
    let mut ptr = 0;
    for (r, s) in changes {
        ensure!(ptr <= r.start && r.end <= source.len(), "Overlapping edits");
        out.push_str(&source[ptr..r.start]);
        out.push_str(&s);
        ptr = r.end;
    }
    out.push_str(&source[ptr..]);
    Ok(out)
}

pub fn groups<'a, 'b>(part: Node<'a, 'b>) -> Vec<Vec<Node<'a, 'b>>> {
    let mut groups: Vec<Vec<_>> = vec![];
    for measure in part.children().filter(|n| n.has_tag_name("measure")) {
        if groups.is_empty()
            || measure.children().any(|n| {
                n.has_tag_name("print")
                    && (n.attribute("new-page") == Some("yes")
                        || n.attribute("new-system") == Some("yes"))
            })
        {
            groups.push(vec![]);
        }
        groups.last_mut().unwrap().push(measure);
    }
    groups
}

fn width(n: Node) -> Option<f64> {
    n.attribute("width")?.parse().ok()
}

fn courtesy(group: &[Node]) -> bool {
    if group.len() < 2 {
        return false;
    }
    let last = group[group.len() - 1];
    let previous = group[group.len() - 2];
    width(last)
        .zip(width(previous))
        .is_some_and(|(a, b)| a < b * 0.55)
        && previous
            .descendants()
            .any(|n| n.has_tag_name("bar-style") && n.text() == Some("light-light"))
        && last.descendants().any(|n| n.has_tag_name("key"))
}

fn id(n: Node) -> Option<usize> {
    n.attribute("number")?.parse().ok()
}

fn align(body: &str, layouts: &[Layout], log: &mut Vec<Value>) -> Result<String> {
    let doc = Document::parse(body)?;
    let parts: Vec<_> = doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("part"))
        .map(groups)
        .collect();
    let systems: Vec<_> = layouts.iter().flat_map(|p| &p.systems).collect();
    let mut edits = vec![];
    if parts.len() < 2 || parts.iter().any(|p| p.len() != systems.len()) {
        log.push(json!({"issue":"unverified part/system correspondence"}));
        return Ok(body.to_owned());
    }
    let mut shifted = false;
    let mut count = 0;
    for (i, system) in systems.into_iter().enumerate() {
        let expected = system.bar_ends.len();
        let all_extra = expected > 0 && parts.iter().all(|p| p[i].len() == expected + 1);
        // A courtesy key change after the last double bar sometimes becomes
        // an extra narrow measure on every staff, populated by spurious notes.
        let drop_last = all_extra
            && parts.iter().filter(|p| courtesy(&p[i])).count() * 2 >= parts.len()
            && i + 1 < parts[0].len()
            && parts
                .iter()
                .filter(|p| p[i + 1][0].descendants().any(|n| n.has_tag_name("key")))
                .count()
                * 2
                >= parts.len();
        let consensus = parts.iter().filter(|p| p[i].len() == expected).count() * 2 > parts.len();
        let mut length = 0;
        for (part_idx, p) in parts.iter().enumerate() {
            let group = &p[i];
            let mut ordinal = count;
            for (j, &m) in group.iter().enumerate() {
                if drop_last && j == expected {
                    edits.push((m.range(), String::new()));
                    log.push(json!({"action":"remove courtesy signature misread as extra measure","part_index":part_idx+1,"system_index":i+1,"source_number":id(m)}));
                    continue;
                }
                // Only use a gap in printed IDs when the other parts and
                // independent staff detector agree. Leave its contents unknown.
                if consensus
                    && group.len() + 1 == expected
                    && j > 0
                    && let Some(curr) = id(m)
                    && id(group[j - 1]).and_then(|v| v.checked_add(2)) == Some(curr)
                    && parts
                        .iter()
                        .filter(|q| q[i].len() == expected && id(q[i][j]) == Some(curr - 1))
                        .count()
                        * 2
                        > parts.len()
                {
                    ordinal += 1;
                    let pos = m.range().start;
                    edits.push((
                        pos..pos,
                        format!(r#"<measure number="{ordinal}"></measure>"#),
                    ));
                    log.push(json!({"issue":"missing measure left empty","part_index":part_idx+1,"measure":ordinal}));
                }
                ordinal += 1;
                if shifted && let Some(attr) = m.attribute_node("number") {
                    edits.push((attr.range_value(), ordinal.to_string()));
                }
            }
            length = length.max(ordinal);
        }
        shifted |= drop_last;
        count = length;
    }
    replace(body, edits)
}

pub fn run(
    input: &Path,
    layouts: &[Layout],
    output: &Path,
    meter: Option<(u32, u32)>,
) -> Result<()> {
    ensure!(
        input != output && (!output.exists() || input.canonicalize()? != output.canonicalize()?),
        "Refusing to overwrite the input"
    );
    let raw = fs::read_to_string(input)?;
    let start = raw
        .find("<score-partwise")
        .context("Expected partwise MusicXML")?;
    let mut edits = Vec::new();
    let aligned = align(&raw[start..], layouts, &mut edits)?;
    let keyed = crate::keys::consensus(&aligned, layouts, &mut edits)?;
    let clefs = crate::clefs::check(&keyed, layouts, &mut edits)?;
    let timed = crate::pulse::refine(&clefs, meter, &mut edits)?;
    let recovered = crate::recover::restore(&timed, layouts, meter, &mut edits)?;
    let (metered, _) = audit::check(&recovered, layouts, meter)?;
    let (fixed, repairs) = crate::repair::fix(&metered)?;
    edits.extend(repairs);
    let (xml, mut report) = audit::check(&fixed, layouts, meter)?;
    report["refinement"] = json!(edits);
    report["engine"] = json!("scan and MusicXML");
    fs::write(
        output.with_extension("json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    fs::write(output, xml)?;
    println!(
        "{} {} ({} review entries)",
        output.display(),
        report["summary"],
        edits.len()
    );
    Ok(())
}
