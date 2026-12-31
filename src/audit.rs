//! Cross-check an external transcription against scan geometry and musical time.
use crate::scan::Layout;
use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn meter(value: &str) -> Result<(u32, u32)> {
    let (beats, unit) = value.split_once('/').context("Expected a meter like 4/4")?;
    let pair = (beats.parse()?, unit.parse()?);
    ensure!(
        (1..=64).contains(&pair.0) && matches!(pair.1, 1 | 2 | 4 | 8 | 16 | 32 | 64),
        "Invalid time signature"
    );
    Ok(pair)
}

fn number(node: Node, name: &str) -> Option<f64> {
    node.children()
        .find(|c| c.has_tag_name(name))?
        .text()?
        .trim()
        .parse()
        .ok()
}

pub fn check(
    xml: &str,
    layouts: &[Layout],
    initial: Option<(u32, u32)>,
) -> Result<(String, Value)> {
    let start = xml
        .find("<score-partwise")
        .context("Missing score-partwise")?;
    let body = &xml[start..];
    let tree = Document::parse(body)?;
    let score = tree.root_element();
    ensure!(score.has_tag_name("score-partwise"), "Expected MusicXML");
    let notes = score
        .descendants()
        .filter(|n| n.has_tag_name("pitch"))
        .count();
    ensure!(notes > 0, "No pitched notes recognized");
    let mut changes = vec![];
    let mut warnings = vec![];
    let mut flagged = BTreeSet::new();
    let mut unchecked = 0;
    let mut systems = vec![];
    let mut part_lengths = vec![];
    let mut ratios: Vec<_> = layouts
        .iter()
        .map(|l| l.height as f64 / l.width as f64)
        .collect();
    ratios.sort_by(f64::total_cmp);
    for n in score.descendants().filter(Node::is_element) {
        if n.has_tag_name("source")
            || (n.has_tag_name("miscellaneous-field") && n.attribute("name") == Some("source-file"))
            || (n.has_tag_name("creator")
                && n.text().is_some_and(|s| s.trim().parse::<u32>().is_ok()))
        {
            changes.push((n.range(), String::new()));
        }
        // A cropped title page should not set the paper size for the whole book.
        if n.has_tag_name("page-layout")
            && layouts.len() > 1
            && let (Some(h), Some(w)) = (number(n, "page-height"), number(n, "page-width"))
            && h < w * ratios[ratios.len() / 2] * 0.75
            && let Some(node) = n.children().find(|c| c.has_tag_name("page-height"))
        {
            changes.push((
                node.range(),
                format!(
                    "<page-height>{:.0}</page-height>",
                    w * ratios[ratios.len() / 2]
                ),
            ));
        }
    }
    for (index, part) in score
        .children()
        .filter(|n| n.has_tag_name("part"))
        .enumerate()
    {
        let id = part.attribute("id").unwrap_or("?");
        let mut divisions = 1.;
        let mut length = None;
        let mut measures = 0;
        for m in part.children().filter(|n| n.has_tag_name("measure")) {
            measures += 1;
            if index == 0 {
                if measures == 1
                    || m.children().any(|n| {
                        n.has_tag_name("print")
                            && (n.attribute("new-system") == Some("yes")
                                || n.attribute("new-page") == Some("yes"))
                    })
                {
                    systems.push(0usize);
                }
                *systems.last_mut().unwrap() += 1;
            }
            if measures == 1
                && let Some((beats, unit)) = initial
            {
                length = Some(4. * beats as f64 / unit as f64);
                let tag =
                    format!("<time><beats>{beats}</beats><beat-type>{unit}</beat-type></time>");
                let attrs = m
                    .children()
                    .find(|n| n.has_tag_name("attributes"))
                    .context("No initial attributes for meter")?;
                if let Some(time) = attrs.children().find(|c| c.has_tag_name("time")) {
                    changes.push((time.range(), tag));
                } else {
                    let pos = attrs
                        .children()
                        .filter(Node::is_element)
                        .find(|n| {
                            !matches!(
                                n.tag_name().name(),
                                "footnote" | "level" | "divisions" | "key"
                            )
                        })
                        .map(|n| n.range().start)
                        .unwrap_or(attrs.range().end - "</attributes>".len());
                    changes.push((pos..pos, tag));
                }
            }
            let (mut pos, mut max) = (0f64, 0f64);
            let mut attack = 0.;
            for n in m.children().filter(Node::is_element) {
                if n.has_tag_name("attributes") {
                    divisions = number(n, "divisions").unwrap_or(divisions);
                    ensure!(divisions > 0., "Invalid MusicXML divisions");
                    if (measures > 1 || initial.is_none())
                        && let Some(time) = n.children().find(|c| c.has_tag_name("time"))
                    {
                        length = number(time, "beats")
                            .zip(number(time, "beat-type"))
                            .filter(|(_, u)| *u > 0.)
                            .map(|(b, u)| 4. * b / u);
                    }
                }
                let dur = number(n, "duration").unwrap_or(0.) / divisions;
                match n.tag_name().name() {
                    "backup" => pos -= dur,
                    "forward" => pos += dur,
                    "note" if n.children().any(|c| c.has_tag_name("chord")) => {
                        max = max.max(attack + dur)
                    }
                    "note" => {
                        attack = pos;
                        pos += dur;
                    }
                    _ => {}
                }
                max = max.max(pos);
            }
            if measures == 1 && length.is_none() {
                warnings.push(json!({"part":id,"issue":"missing initial meter"}));
            }
            if length.is_none() {
                unchecked += 1;
            }
            if let Some(expected) = length
                && (max - expected).abs() > 0.001
                && m.attribute("implicit") != Some("yes")
            {
                flagged.insert(measures);
                warnings.push(json!({"part":id,"measure":measures,"issue":"check duration","quarters":max,"expected":expected}));
            }
        }
        part_lengths.push(measures);
    }
    let detected: Vec<_> = layouts
        .iter()
        .flat_map(|p| &p.systems)
        .map(|s| s.bar_ends.len())
        .collect();
    if !layouts.is_empty() && detected != systems {
        warnings
            .push(json!({"issue":"check system boundaries","scan":detected,"musicxml":systems}));
    }
    if part_lengths.windows(2).any(|w| w[0] != w[1]) {
        warnings.push(json!({"issue":"unequal part lengths","counts":part_lengths}));
    }
    let mut clean = body.to_string();
    changes.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    for (range, replacement) in changes {
        clean.replace_range(range, &replacement);
    }
    Document::parse(&clean)?;
    let summary = json!({"notes":notes,"measures":part_lengths.first(),"parts":part_lengths.len(),"systems":systems.len(),
        "pages":layouts.len(),"warnings":warnings.len(),"duration_flags":flagged.len(),"part_measures_without_meter":unchecked});
    let report = json!({"status":"draft","engine":"Audiveris","meter_override":initial,
        "summary":summary,"warnings":warnings});
    Ok((format!("{}{}", &xml[..start], clean), report))
}

#[cfg(test)]
mod tests {
    #[test]
    fn time_signature_and_warning() {
        let xml = r#"<score-partwise><identification><source>local.pdf</source></identification><part id="v"><measure><attributes><divisions>2</divisions><clef/></attributes><note><pitch/><duration>8</duration></note></measure></part></score-partwise>"#;
        let (clean, report) = super::check(xml, &[], Some((12, 8))).unwrap();
        assert!(clean.contains("</time><clef"));
        assert!(!clean.contains("local.pdf"));
        assert_eq!(report["summary"]["duration_flags"], 1);
        assert!(super::meter("2/0").is_err());
    }
}
