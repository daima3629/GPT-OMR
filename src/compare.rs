//! Compare multisets per part and measure. Reference data is never used by recognition.
use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

type Score = BTreeMap<(String, usize), Vec<Note>>;
#[derive(Serialize, Clone, Eq, PartialEq, Ord, PartialOrd)]
struct Note {
    step: char,
    octave: i32,
    alter: String,
    duration_quarters: String,
    onset_quarters: String,
    staff: u32,
}

fn text<'a>(node: Node<'a, '_>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.has_tag_name(tag))?
        .text()
        .map(str::trim)
}

// Reduce the fraction to compare scores with different ticks per quarter.
fn quarters(ticks: i64, divisions: i64) -> String {
    let (mut a, mut b) = (ticks, divisions);
    while b != 0 {
        (a, b) = (b, a.rem_euclid(b));
    }
    if a == divisions {
        (ticks / a).to_string()
    } else {
        format!("{}/{}", ticks / a, divisions / a)
    }
}

fn parse(source: &str) -> Result<Score> {
    // MuseScore adds an external MusicXML DTD declaration. Skip just that
    // declaration without loading resources or enabling entity expansion.
    let cleaned;
    let source = if let Some((prefix, tail)) = source.split_once("<!DOCTYPE score-partwise ") {
        let (declaration, rest) = tail
            .split_once('>')
            .context("Incomplete MusicXML DOCTYPE")?;
        ensure!(
            !prefix.contains("<score-partwise")
                && !declaration.contains(['[', '<'])
                && (declaration.starts_with("PUBLIC ") || declaration.starts_with("SYSTEM ")),
            "Unsupported MusicXML DOCTYPE"
        );
        cleaned = format!("{prefix}{rest}");
        &cleaned
    } else {
        source
    };
    let doc = Document::parse(source)?;
    let root = doc.root_element();
    ensure!(
        root.has_tag_name("score-partwise"),
        "Expected partwise MusicXML"
    );
    let mut names = BTreeMap::new();
    for item in root.descendants().filter(|n| n.has_tag_name("score-part")) {
        let id = item.attribute("id").context("Missing part ID")?;
        names.insert(id, text(item, "part-name").context("Missing part name")?);
    }
    let mut score = Score::new();
    let mut seen = BTreeSet::new();
    for part in root.children().filter(|n| n.has_tag_name("part")) {
        let name = *names
            .get(part.attribute("id").context("Missing part ID")?)
            .context("Unknown part")?;
        ensure!(seen.insert(name), "Duplicate part name: {name}");
        let mut divisions = 1i64;
        for (index, measure) in part
            .children()
            .filter(|n| n.has_tag_name("measure"))
            .enumerate()
        {
            let mut cursor = 0i64;
            let mut onset = 0;
            for item in measure.children().filter(Node::is_element) {
                let tag = item.tag_name().name();
                if tag == "attributes"
                    && let Some(value) = text(item, "divisions")
                {
                    let d = value.parse::<i64>()?;
                    ensure!(
                        d > 0 && (cursor == 0 || d == divisions),
                        "Unsupported divisions change"
                    );
                    divisions = d;
                }
                if !matches!(tag, "note" | "backup" | "forward") {
                    continue;
                }
                let dur = text(item, "duration").unwrap_or("0").parse::<i64>()?;
                ensure!(dur >= 0, "Negative duration");
                if !item.children().any(|n| n.has_tag_name("chord")) {
                    onset = cursor;
                    cursor = cursor
                        .checked_add(if tag == "backup" { -dur } else { dur })
                        .context("Invalid position")?;
                }
                if let Some(pitch) = item.children().find(|n| n.has_tag_name("pitch")) {
                    let alter = text(pitch, "alter").unwrap_or("0").parse::<f64>()?;
                    ensure!(alter.is_finite(), "Invalid accidental");
                    score
                        .entry((name.to_string(), index + 1))
                        .or_default()
                        .push(Note {
                            step: text(pitch, "step").context("Missing step")?.parse()?,
                            octave: text(pitch, "octave").context("Missing octave")?.parse()?,
                            alter: alter.to_string(),
                            duration_quarters: quarters(dur, divisions),
                            onset_quarters: quarters(onset, divisions),
                            staff: text(item, "staff").unwrap_or("1").parse()?,
                        });
                }
            }
        }
    }
    ensure!(!seen.is_empty(), "Missing MusicXML parts");
    Ok(score)
}

#[derive(Default, Serialize)]
struct Counts {
    reference: usize,
    predicted: usize,
    pitch: usize,
    pitch_duration: usize,
    pitch_duration_onset: usize,
    with_staff: usize,
}
impl Counts {
    fn add(&mut self, other: &Self) {
        self.reference += other.reference;
        self.predicted += other.predicted;
        self.pitch += other.pitch;
        self.pitch_duration += other.pitch_duration;
        self.pitch_duration_onset += other.pitch_duration_onset;
        self.with_staff += other.with_staff;
    }
}

fn unmatched<'a, K: Ord>(
    a: &'a [Note],
    b: &'a [Note],
    key: impl Fn(&'a Note) -> K,
) -> Vec<&'a Note> {
    let mut counts = BTreeMap::<K, usize>::new();
    for n in b {
        *counts.entry(key(n)).or_default() += 1;
    }
    let mut missing = Vec::new();
    for n in a {
        let count = counts.entry(key(n)).or_default();
        if *count > 0 {
            *count -= 1
        } else {
            missing.push(n)
        }
    }
    missing
}

fn compare(reference: &Score, predicted: &Score) -> serde_json::Value {
    let mut total = Counts::default();
    let mut parts = BTreeMap::<&str, Counts>::new();
    let mut differences = vec![];
    for key in reference
        .keys()
        .chain(predicted.keys())
        .collect::<BTreeSet<_>>()
    {
        let (part, measure) = key;
        let a = reference.get(key).map_or(&[][..], Vec::as_slice);
        let b = predicted.get(key).map_or(&[][..], Vec::as_slice);
        let missing = unmatched(a, b, |n| n);
        let extra = unmatched(b, a, |n| n);
        let counts = Counts {
            reference: a.len(),
            predicted: b.len(),
            pitch: a.len() - unmatched(a, b, |n| (n.step, n.octave, &n.alter)).len(),
            pitch_duration: a.len()
                - unmatched(a, b, |n| (n.step, n.octave, &n.alter, &n.duration_quarters)).len(),
            pitch_duration_onset: a.len()
                - unmatched(a, b, |n| {
                    (
                        n.step,
                        n.octave,
                        &n.alter,
                        &n.duration_quarters,
                        &n.onset_quarters,
                    )
                })
                .len(),
            with_staff: a.len() - missing.len(),
        };
        total.add(&counts);
        parts.entry(part).or_default().add(&counts);
        if !missing.is_empty() || !extra.is_empty() {
            let mut diff = json!(counts);
            diff["part"] = json!(part);
            diff["measure"] = json!(measure);
            diff["reference_only"] = json!(missing);
            diff["predicted_only"] = json!(extra);
            differences.push(diff);
        }
    }
    json!({"total":total,"parts":parts,"differences":differences})
}

pub fn run(reference: &Path, predicted: &Path) -> Result<()> {
    let read = |path: &Path| {
        parse(&fs::read_to_string(path)?).with_context(|| format!("Parsing {}", path.display()))
    };
    let result = compare(&read(reference)?, &read(predicted)?);
    let output = predicted.with_extension("comparison.json");
    ensure!(
        output != reference && output != predicted,
        "Conflicting output path"
    );
    fs::write(&output, serde_json::to_vec_pretty(&result)?)?;
    println!("{} {}", output.display(), result["total"]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chords_and_duplicates() {
        let xml = r#"<score-partwise><part-list><score-part id="P1"><part-name>S</part-name></score-part></part-list>
        <part id="P1"><measure><attributes><divisions>2</divisions></attributes>
        <note><pitch><step>A</step><octave>4</octave></pitch><duration>1</duration></note>
        <note><chord/><pitch><step>A</step><octave>4</octave></pitch><duration>1</duration></note>
        <backup><duration>1</duration></backup>
        <note><pitch><step>B</step><octave>4</octave></pitch><duration>1</duration></note>
        </measure></part></score-partwise>"#;
        let a = parse(&format!(
            r#"<!DOCTYPE score-partwise SYSTEM "partwise.dtd">{xml}"#
        ))
        .unwrap();
        let b = parse(
            &xml.replace("2</divisions>", "4</divisions>")
                .replace("1</duration>", "2</duration>")
                .replace("<chord/>", ""),
        )
        .unwrap();
        let result = compare(&a, &b);
        assert_eq!(result["total"]["pitch_duration"], 3);
        assert_eq!(result["total"]["with_staff"], 1);
        assert_eq!(
            result["differences"][0]["predicted_only"][0]["onset_quarters"],
            "1/2"
        );
    }
}
