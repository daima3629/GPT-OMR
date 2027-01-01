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
    tie_start: bool,
    tie_stop: bool,
}
fn note_key(n: &Note) -> (char, i32, &str, &str, &str, u32) {
    (
        n.step,
        n.octave,
        &n.alter,
        &n.duration_quarters,
        &n.onset_quarters,
        n.staff,
    )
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

pub fn range(text: &str) -> Result<(usize, usize)> {
    let (a, b) = text
        .split_once('-')
        .context("Expected a range such as 14-18")?;
    let pair = (a.parse()?, b.parse()?);
    ensure!(pair.0 > 0 && pair.1 >= pair.0, "Invalid measure range");
    Ok(pair)
}

#[cfg(test)]
fn parse(source: &str) -> Result<Score> {
    Ok(read_score(source, None, None)?.0)
}

fn read_score(
    source: &str,
    order: Option<&[String]>,
    selection: Option<(usize, usize)>,
) -> Result<(Score, Vec<String>)> {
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
    let mut labels = vec![];
    for (position, part) in root
        .children()
        .filter(|n| n.has_tag_name("part"))
        .enumerate()
    {
        let source_name = *names
            .get(part.attribute("id").context("Missing part ID")?)
            .context("Unknown part")?;
        let name = match order {
            Some(labels) => labels
                .get(position)
                .context("More parts than reference")?
                .as_str(),
            None => source_name,
        };
        ensure!(
            seen.insert(name),
            "Duplicate part name: {name}. For a matching part order, use --by-order."
        );
        labels.push(name.to_string());
        if let Some((_, last)) = selection {
            ensure!(
                part.children()
                    .filter(|n| n.has_tag_name("measure"))
                    .count()
                    >= last,
                "Excerpt outside reference part {name}"
            );
        }
        let mut divisions = 1i64;
        for (index, measure) in part
            .children()
            .filter(|n| n.has_tag_name("measure"))
            .enumerate()
        {
            let number = index + 1;
            if selection.is_some_and(|(_, b)| number > b) {
                break;
            }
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
                    let first = selection.map_or(1, |pair| pair.0);
                    if number < first {
                        continue;
                    }
                    let alter = text(pitch, "alter").unwrap_or("0").parse::<f64>()?;
                    ensure!(alter.is_finite(), "Invalid accidental");
                    score
                        .entry((name.to_string(), number - first + 1))
                        .or_default()
                        .push(Note {
                            step: text(pitch, "step").context("Missing step")?.parse()?,
                            octave: text(pitch, "octave").context("Missing octave")?.parse()?,
                            alter: alter.to_string(),
                            duration_quarters: quarters(dur, divisions),
                            onset_quarters: quarters(onset, divisions),
                            staff: text(item, "staff").unwrap_or("1").parse()?,
                            tie_start: item.children().any(|n| {
                                n.has_tag_name("tie") && n.attribute("type") == Some("start")
                            }),
                            tie_stop: item.children().any(|n| {
                                n.has_tag_name("tie") && n.attribute("type") == Some("stop")
                            }),
                        });
                }
            }
        }
    }
    ensure!(!seen.is_empty(), "Missing MusicXML parts");
    ensure!(
        order.is_none_or(|o| o.len() == labels.len()),
        "Fewer parts than reference"
    );
    Ok((score, labels))
}

#[derive(Default, Serialize)]
struct Counts {
    reference: usize,
    predicted: usize,
    pitch: usize,
    pitch_duration: usize,
    pitch_duration_onset: usize,
    with_staff: usize,
    with_ties: usize,
    reference_tie_starts: usize,
    predicted_tie_starts: usize,
    matched_tie_starts: usize,
}
impl Counts {
    fn add(&mut self, other: &Self) {
        self.reference += other.reference;
        self.predicted += other.predicted;
        self.pitch += other.pitch;
        self.pitch_duration += other.pitch_duration;
        self.pitch_duration_onset += other.pitch_duration_onset;
        self.with_staff += other.with_staff;
        self.with_ties += other.with_ties;
        self.reference_tie_starts += other.reference_tie_starts;
        self.predicted_tie_starts += other.predicted_tie_starts;
        self.matched_tie_starts += other.matched_tie_starts;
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
    let mut tie_differences = vec![];
    for key in reference
        .keys()
        .chain(predicted.keys())
        .collect::<BTreeSet<_>>()
    {
        let (part, measure) = key;
        let a = reference.get(key).map_or(&[][..], Vec::as_slice);
        let b = predicted.get(key).map_or(&[][..], Vec::as_slice);
        let missing = unmatched(a, b, note_key);
        let extra = unmatched(b, a, note_key);
        let missing_ties = unmatched(a, b, |n| n);
        let extra_ties = unmatched(b, a, |n| n);
        let reference_tie_starts = a.iter().filter(|n| n.tie_start).count();
        let unmatched_starts = unmatched(a, b, |n| (note_key(n), n.tie_start))
            .iter()
            .filter(|n| n.tie_start)
            .count();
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
            with_ties: a.len() - missing_ties.len(),
            reference_tie_starts,
            predicted_tie_starts: b.iter().filter(|n| n.tie_start).count(),
            matched_tie_starts: reference_tie_starts - unmatched_starts,
        };
        if missing_ties
            .iter()
            .chain(extra_ties.iter())
            .any(|n| n.tie_start || n.tie_stop)
        {
            tie_differences.push(json!({"part":part,"measure":measure,"reference_only":missing_ties,"predicted_only":extra_ties}));
        }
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
    let ratio = |a: usize, b: usize| {
        if b == 0 {
            None
        } else {
            Some(a as f64 / b as f64)
        }
    };
    json!({"total":total,"parts":parts,"differences":differences,"tie_differences":tie_differences,"metrics":{
        "precision":ratio(total.with_staff,total.predicted),
        "recall":ratio(total.with_staff,total.reference),
        "f1":ratio(2*total.with_staff,total.reference+total.predicted)}})
}

pub fn run(
    reference: &Path,
    predicted: &Path,
    by_order: bool,
    selection: Option<(usize, usize)>,
) -> Result<()> {
    let (expected, names) = read_score(&fs::read_to_string(reference)?, None, selection)
        .context("Parsing reference")?;
    let (actual, _) = read_score(
        &fs::read_to_string(predicted)?,
        by_order.then_some(names.as_slice()),
        None,
    )
    .context("Parsing prediction")?;
    let mut result = compare(&expected, &actual);
    result["by_order"] = json!(by_order);
    result["reference_measures"] = json!(selection);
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
        let tied =
            parse(&xml.replacen("</duration>", r#"</duration><tie type="start"/>"#, 1)).unwrap();
        let ties = compare(&tied, &a);
        assert_eq!(ties["total"]["with_staff"], 3);
        assert_eq!(ties["total"]["with_ties"], 2);
        assert_eq!(ties["total"]["reference_tie_starts"], 1);
        assert_eq!(ties["total"]["matched_tie_starts"], 0);
        assert_eq!(ties["tie_differences"][0]["measure"], 1);
        assert_eq!(compare(&tied, &tied)["total"]["matched_tie_starts"], 1);
        assert_eq!(result["total"]["pitch_duration"], 3);
        assert_eq!(result["total"]["with_staff"], 1);
        assert_eq!(
            result["differences"][0]["predicted_only"][0]["onset_quarters"],
            "1/2"
        );
    }
}
