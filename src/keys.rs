//! Concert-pitch scores: reject isolated key readings inconsistent with the ensemble.
use crate::reconcile::{Edit, replace, text};
use anyhow::Result;
use roxmltree::{Document, Node};
use serde_json::{Value, json};

pub fn alter(step: char, fifths: i32) -> i32 {
    let order = if fifths < 0 { "BEADGCF" } else { "FCGDAEB" };
    if order
        .chars()
        .take(fifths.unsigned_abs() as usize)
        .any(|s| s == step)
    {
        fifths.signum()
    } else {
        0
    }
}

pub fn retune(note: Node, old: i32, new: i32, edits: &mut Vec<Edit>) {
    if old == new
        || note.children().any(|c| {
            c.has_tag_name("accidental")
                || (c.has_tag_name("tie") && c.attribute("type") == Some("stop"))
        })
    {
        return;
    }
    let Some(pitch) = note.children().find(|c| c.has_tag_name("pitch")) else {
        return;
    };
    let a = pitch.children().find(|c| c.has_tag_name("alter"));
    if text(pitch, "alter").unwrap_or("0").parse::<f32>().ok() != Some(old as f32) {
        return;
    }
    let value = if new == 0 {
        String::new()
    } else {
        format!("<alter>{new}</alter>")
    };
    if let Some(a) = a {
        edits.push((a.range(), value));
    } else if let Some(o) = pitch.children().find(|c| c.has_tag_name("octave")) {
        let pos = o.range().start;
        edits.push((pos..pos, value));
    }
}

fn insert(m: Node, key: i32) -> Option<Edit> {
    let xml = format!("<key><fifths>{key}</fifths></key>");
    let first = m.children().find(|c| {
        c.is_element() && !matches!(c.tag_name().name(), "print" | "bookmark" | "link")
    })?;
    if first.has_tag_name("attributes") {
        let pos = first
            .children()
            .rfind(|c| {
                c.is_element() && matches!(c.tag_name().name(), "footnote" | "level" | "divisions")
            })
            .map(|c| c.range().end)
            .or_else(|| {
                first
                    .children()
                    .find(Node::is_element)
                    .map(|c| c.range().start)
            })?;
        Some((pos..pos, xml))
    } else {
        let pos = first.range().start;
        Some((pos..pos, format!("<attributes>{xml}</attributes>")))
    }
}

pub fn consensus(
    xml: &str,
    layouts: &[crate::scan::Layout],
    log: &mut Vec<Value>,
) -> Result<String> {
    let doc = Document::parse(xml)?;
    let parts: Vec<Vec<_>> = doc
        .root_element()
        .children()
        .filter(|p| p.has_tag_name("part"))
        .map(|p| p.children().filter(|m| m.has_tag_name("measure")).collect())
        .collect();
    if parts.len() < 3
        || parts.iter().any(|p| p.len() != parts[0].len())
        || doc
            .descendants()
            .any(|n| n.has_tag_name("transpose") || n.has_tag_name("key-step"))
    {
        return Ok(xml.to_owned());
    }
    let sizes: Vec<usize> = parts
        .iter()
        .map(|p| {
            if p.iter().any(|m| {
                m.descendants()
                    .any(|n| n.has_tag_name("staves") && n.text() == Some("2"))
            }) {
                2
            } else {
                1
            }
        })
        .collect();
    let count = sizes.iter().sum::<usize>();
    let systems: Vec<_> = layouts.iter().flat_map(|p| &p.systems).collect();
    let mut signatures = vec![];
    if (sizes == [1, 1, 1, 1, 2] || sizes == [1, 1, 2])
        && let Some(p) = doc
            .root_element()
            .children()
            .find(|p| p.has_tag_name("part"))
    {
        let measures = crate::reconcile::groups(p);
        if measures.len() == systems.len() {
            for (s, g) in systems.iter().zip(measures) {
                if s.signatures.len() == g.len() {
                    signatures.extend_from_slice(&s.signatures);
                } else {
                    signatures.extend(vec![None; g.len()]);
                }
            }
        }
    }
    let mut optical = None;
    let mut changes = vec![];
    let mut raw = vec![[0; 2]; parts.len()];
    let mut written = raw.clone();
    for mi in 0..parts[0].len() {
        let mut keys = vec![Vec::new(); parts.len()];
        for (i, part) in parts.iter().enumerate() {
            for k in part[mi].descendants().filter(|n| n.has_tag_name("key")) {
                let Some(f) = k.children().find(|n| n.has_tag_name("fifths")) else {
                    return Ok(xml.to_owned());
                };
                let Some(v) = f
                    .text()
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .filter(|v| v.abs_diff(0) <= 7)
                else {
                    return Ok(xml.to_owned());
                };
                let idx = match k.attribute("number") {
                    Some("1") => 0,
                    Some("2") => 1,
                    None => 2,
                    _ => return Ok(xml.to_owned()),
                };
                if idx == 2 {
                    raw[i] = [v; 2];
                    written[i] = [v; 2];
                } else {
                    raw[i][idx] = v;
                    written[i][idx] = v;
                }
                keys[i].push((f, v));
            }
        }
        if keys.iter().any(|k| !k.is_empty()) {
            optical = None;
        }
        // A mid-system change may be missed on all staves. Require the
        // same reading again at the next written signature before retuning.
        if let Some(&Some(value)) = signatures.get(mi)
            && (raw.iter().any(|v| *v != raw[0])
                || (mi > 0
                    && (value.abs() >= 3
                        || parts
                            .iter()
                            .all(|p| p[mi].descendants().any(|n| n.has_tag_name("clef"))))
                    && signatures[mi + 1..].iter().flatten().next() == Some(&value)))
        {
            optical = Some(value);
        }
        let Some(target) = optical.or_else(|| {
            (-7..=7).find(|&v| {
                let votes: usize = raw
                    .iter()
                    .zip(&sizes)
                    .map(|(k, &n)| k[..n].iter().filter(|&&x| x == v).count())
                    .sum();
                votes * 4 >= 3 * count
                    || raw.iter().filter(|k| **k == [v, v]).count() * 4 >= 3 * parts.len()
                    || (votes * 2 > count
                        && written.iter().filter(|k| **k == [v, v]).count() * 4 >= parts.len() * 3)
            })
        }) else {
            continue;
        };
        for (i, part) in parts.iter().enumerate() {
            let m = part[mi];
            if written[i] != [target; 2] {
                if keys[i].is_empty() {
                    let Some(edit) = insert(m, target) else {
                        continue;
                    };
                    changes.push(edit);
                } else {
                    for &(f, v) in &keys[i] {
                        if v != target {
                            changes.push((f.range(), format!("<fifths>{target}</fifths>")));
                        }
                    }
                }
                written[i] = [target; 2];
                log.push(json!({"action":"key consensus","measure":mi+1,"part_index":i+1,"fifths":target}));
            }
            if raw[i] == [target; 2] {
                continue;
            }
            let mut marked = std::collections::HashSet::new();
            for n in m.children().filter(|n| n.has_tag_name("note")) {
                let idx = match text(n, "staff") {
                    Some("2") => 1,
                    _ => 0,
                };
                let Some(p) = n.children().find(|c| c.has_tag_name("pitch")) else {
                    continue;
                };
                let Some(step) = text(p, "step").and_then(|s| s.chars().next()) else {
                    continue;
                };
                let id = (idx, step, text(p, "octave"));
                if text(n, "accidental").is_some() {
                    marked.insert(id);
                }
                if !marked.contains(&id) {
                    retune(
                        n,
                        alter(step, raw[i][idx]),
                        alter(step, target),
                        &mut changes,
                    );
                }
            }
        }
    }
    replace(xml, changes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn append_key_after_divisions() {
        let xml = "<measure><attributes><divisions>24</divisions></attributes></measure>";
        let doc = roxmltree::Document::parse(xml).unwrap();
        let edit = super::insert(doc.root_element(), -3).unwrap();
        let result = super::replace(xml, vec![edit]).unwrap();
        assert!(result.contains("</divisions><key><fifths>-3</fifths></key></attributes>"));
    }
    #[test]
    fn preserve_explicit_and_tied_notes() {
        let note = |extra: &str| {
            format!(
                "<note><pitch><step>B</step><alter>-1</alter><octave>3</octave></pitch>{extra}</note>"
            )
        };
        let xml = format!(
            r#"<score-partwise><part><measure/></part><part><measure/></part><part><measure/></part>
        <part><measure><attributes><key><fifths>-1</fifths></key></attributes>{}{}{}</measure></part></score-partwise>"#,
            note(""),
            note(r#"<tie type="stop"/>"#),
            note("<accidental>flat</accidental>")
        );
        let result = super::consensus(&xml, &[], &mut vec![]).unwrap();
        assert_eq!(result.matches("<alter>").count(), 2);
        assert!(result.contains("<fifths>0</fifths>"));
        let transposed = xml.replace("<attributes>", "<attributes><transpose/>");
        assert_eq!(
            super::consensus(&transposed, &[], &mut vec![]).unwrap(),
            transposed
        );
    }
}
