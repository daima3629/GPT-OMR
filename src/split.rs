//! Split a pair of condensed vocal parts. Preserve the existing time axis,
//! including independent rests, pickups, crossing parts, and changes of meter.
use crate::reconcile::{Edit, replace, text};
use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::Path,
};

fn raw<'a>(n: Node<'_, 'a>) -> &'a str {
    &n.document().input_text()[n.range()]
}
pub(crate) fn fragment(n: Node, mut edits: Vec<Edit>) -> Result<String> {
    for (r, _) in &mut edits {
        r.start -= n.range().start;
        r.end -= n.range().start;
    }
    replace(raw(n), edits)
}
fn has(n: Node, tag: &str) -> bool {
    n.children().any(|c| c.has_tag_name(tag))
}
pub(crate) fn pitch(n: Node) -> i32 {
    let Some(p) = n.children().find(|c| c.has_tag_name("pitch")) else {
        return -1;
    };
    let step = text(p, "step").and_then(|s| "CDEFGAB".find(s)).unwrap_or(0);
    let oct = text(p, "octave")
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(0);
    i32::from(oct) * 7 + step as i32
}

#[derive(Default)]
struct Line {
    xml: String,
    cursor: i64,
}
impl Line {
    fn seek(&mut self, at: i64) {
        if self.cursor != at {
            let tag = if at > self.cursor {
                "forward"
            } else {
                "backup"
            };
            write!(
                self.xml,
                "<{tag}><duration>{}</duration></{tag}>",
                self.cursor.abs_diff(at)
            )
            .unwrap();
            self.cursor = at;
        }
    }
}

fn render(notes: &[Node], line: &mut Line, onset: i64, divisi: bool) -> Result<()> {
    line.seek(onset);
    for (j, &n) in notes.iter().enumerate() {
        let mut edits = vec![];
        if j == 0 {
            if let Some(ch) = n.children().find(|c| c.has_tag_name("chord")) {
                edits.push((ch.range(), String::new()));
            }
            line.cursor += duration(n)?;
        }
        if !divisi && let Some(v) = n.children().find(|c| c.has_tag_name("voice")) {
            edits.push((v.range(), "<voice>1</voice>".into()));
        }
        line.xml.push_str(&fragment(n, edits)?);
    }
    Ok(())
}
fn duration(n: Node) -> Result<i64> {
    if has(n, "grace") {
        return Ok(0);
    }
    Ok(i64::from(
        text(n, "duration")
            .context("Missing duration")?
            .parse::<u32>()?,
    ))
}

fn measure(m: Node, staff: usize, index: usize, log: &mut Vec<Value>) -> Result<[String; 2]> {
    let nodes: Vec<_> = m.children().filter(Node::is_element).collect();
    if nodes.is_empty() {
        return Ok([raw(m).to_owned(), raw(m).to_owned()]);
    }
    let mut lines = [Line::default(), Line::default()];
    let mut stems = BTreeMap::new();
    for &n in &nodes {
        if n.has_tag_name("note") && !has(n, "chord") {
            let v = text(n, "voice").unwrap_or("1");
            *stems.entry(v).or_insert(0i32) += match text(n, "stem") {
                Some("up") => 1,
                Some("down") => -1,
                _ => 0,
            };
        }
    }
    let mut ranked: Vec<_> = stems.keys().copied().collect();
    ranked.sort_by_key(|&v| (-stems[v], v.parse::<u32>().unwrap_or(u32::MAX)));
    let multi = ranked.len() >= 2;
    let mut issue = BTreeSet::new();
    if ranked.len() > 2 {
        issue.insert("more than two voices");
    }
    if multi && stems[ranked[0]] == stems[ranked[1]] {
        issue.insert("voice order used for matching stem directions");
    }
    let mut pos = 0;
    let mut shared = 0;
    let mut i = 0;
    while i < nodes.len() {
        let n = nodes[i];
        i += 1;
        match n.tag_name().name() {
            "backup" => {
                pos -= duration(n)?;
                ensure!(
                    pos >= 0,
                    "Negative onset in vocal staff {staff} measure {index}"
                );
            }
            "forward" => pos += duration(n)?,
            "note" => {
                let mut chord = vec![n];
                while i < nodes.len() && nodes[i].has_tag_name("note") && has(nodes[i], "chord") {
                    chord.push(nodes[i]);
                    i += 1;
                }
                let d = duration(n)?;
                if !multi && chord.len() > 1 {
                    if chord.len() > 2 {
                        issue.insert("divisi retained on lower staff");
                    }
                    let high = chord
                        .iter()
                        .enumerate()
                        .max_by_key(|(_, nt)| pitch(**nt))
                        .unwrap()
                        .0;
                    let upper = chord.remove(high);
                    render(&[upper], &mut lines[0], pos, false)?;
                    render(&chord, &mut lines[1], pos, false)?;
                } else if multi {
                    let v = text(n, "voice").unwrap_or("1");
                    let idx = usize::from(ranked[0] != v);
                    if chord.len() > 1 {
                        issue.insert("chord within separate voices");
                    }
                    render(&chord, &mut lines[idx], pos, ranked.len() > 2)?;
                } else {
                    if has(n, "pitch") {
                        shared += 1;
                    }
                    for line in &mut lines {
                        render(&chord, line, pos, false)?;
                    }
                }
                pos += d;
            }
            _ => {
                for (idx, line) in lines.iter_mut().enumerate() {
                    if idx == 1 && matches!(n.tag_name().name(), "direction" | "harmony" | "sound")
                    {
                        continue;
                    }
                    if !matches!(n.tag_name().name(), "barline" | "print") {
                        line.seek(pos);
                    }
                    line.xml.push_str(raw(n));
                }
            }
        }
    }
    if shared > 0 || !issue.is_empty() {
        log.push(json!({"staff":staff,"measure":index,"unison_assumptions":shared,"check":issue}));
    }
    let [a, b] = lines;
    let range = nodes[0].range().start..nodes.last().unwrap().range().end;
    Ok([
        fragment(m, vec![(range.clone(), a.xml)])?,
        fragment(m, vec![(range, b.xml)])?,
    ])
}

// Rename local XML IDs, including instrument and MIDI references, after
// selecting the notes to keep. Do not rewrite references to the piano.
fn rename(xml: &str, name: &str) -> Result<String> {
    let doc = Document::parse(xml)?;
    let mut edits = vec![];
    for n in doc.descendants().filter(Node::is_element) {
        if n.has_tag_name("part-name") || n.has_tag_name("part-abbreviation") {
            let tag = n.tag_name().name();
            let label = if tag == "part-name" { name } else { &name[..1] };
            edits.push((n.range(), format!("<{tag}>{label}</{tag}>")));
        } else if n.has_tag_name("part-name-display") || n.has_tag_name("part-abbreviation-display")
        {
            edits.push((n.range(), String::new()));
        } else if let Some(id) = n.attribute_node("id") {
            let start = id.range_value().start;
            edits.push((start..start, format!("Vocal{name}_")));
        }
    }
    replace(xml, edits)
}

fn split(xml: &str) -> Result<(String, Vec<Value>)> {
    let doc = Document::parse(xml)?;
    let score = doc.root_element();
    let parts: Vec<_> = score
        .children()
        .filter(|c| c.has_tag_name("part"))
        .collect();
    ensure!(
        score.has_tag_name("score-partwise") && (2..=3).contains(&parts.len()),
        "Expected two condensed vocal parts with optional piano"
    );
    let mut changes = vec![];
    let mut log = vec![];
    for (i, names) in [["Soprano", "Alto"], ["Tenor", "Bass"]].iter().enumerate() {
        let p = parts[i];
        let id = p.attribute("id").context("Missing part ID")?;
        let info = score
            .descendants()
            .find(|n| n.has_tag_name("score-part") && n.attribute("id") == Some(id))
            .context("Missing score-part")?;
        ensure!(
            !p.descendants()
                .any(|n| matches!(n.tag_name().name(), "staves" | "staff")
                    && n.text().is_some_and(|v| v.trim() != "1")),
            "Expected single-staff vocal parts"
        );
        let mut edits = [vec![], vec![]];
        for (j, m) in p
            .children()
            .filter(|c| c.has_tag_name("measure"))
            .enumerate()
        {
            let pair = measure(m, i + 1, j + 1, &mut log)?;
            for (k, piece) in pair.into_iter().enumerate() {
                edits[k].push((m.range(), piece));
            }
        }
        let mut header = String::new();
        let mut content = String::new();
        for (name, patches) in names.iter().zip(edits) {
            header.push_str(&rename(raw(info), name)?);
            content.push_str(&rename(&fragment(p, patches)?, name)?);
        }
        changes.push((info.range(), header));
        changes.push((p.range(), content));
    }
    let result = replace(xml, changes)?;
    Document::parse(&result)?;
    Ok((result, log))
}
pub fn run(input: &Path) -> Result<()> {
    let xml = fs::read_to_string(input)?;
    let start = xml
        .find("<score-partwise")
        .context("Expected partwise MusicXML")?;
    let (result, log) = split(&xml[start..])?;
    let output = input.with_extension("satb.musicxml");
    let (clean, mut report) = crate::audit::check(&result, &[], None)?;
    report["engine"] = json!("condensed vocal parts");
    report["split"] = json!(log);
    fs::write(
        output.with_extension("json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    fs::write(&output, clean)?;
    println!("{} {}", output.display(), report["summary"]);
    Ok(())
}
