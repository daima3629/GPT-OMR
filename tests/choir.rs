use roxmltree::Document;
use std::{fs, process::Command};

#[test]
fn packed_chord_crossing_and_unison() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("packed.musicxml");
    let note = |step: &str, voice: i32, stem: &str, chord: &str| {
        format!(
            "<note>{chord}<pitch><step>{step}</step><octave>4</octave></pitch><duration>1</duration><voice>{voice}</voice><stem>{stem}</stem></note>"
        )
    };
    let a = note("A", 1, "up", "");
    let b = note("B", 1, "up", "<chord/>");
    let c = note("C", 1, "up", "");
    let d = note("D", 2, "down", "");
    let xml = format!(
        r#"<score-partwise><part-list>
    <score-part id="u"><part-name>Vocal</part-name></score-part>
    <score-part id="v"><part-name>Vocal</part-name></score-part>
    <score-part id="p"><part-name>Piano</part-name></score-part></part-list>
    <part id="u"><measure number="1">{a}{b}</measure><measure number="2">{c}<backup><duration>1</duration></backup>{d}</measure></part>
    <part id="v"><measure number="1">{c}</measure><measure number="2">{a}</measure></part>
    <part id="p"><measure number="1">{a}{b}</measure><measure number="2">{a}</measure></part></score-partwise>"#
    );
    fs::write(&source, &xml).unwrap();
    let r = Command::new(env!("CARGO_BIN_EXE_gpt-omr"))
        .arg(&source)
        .arg("--split-satb")
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(fs::read_to_string(source).unwrap(), xml);
    let result = fs::read_to_string(dir.path().join("packed.satb.musicxml")).unwrap();
    let doc = Document::parse(&result).unwrap();
    let parts: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("part"))
        .collect();
    assert_eq!(parts.len(), 5);
    for (p, expected) in parts.iter().zip(["BC", "AD", "CA", "CA", "ABA"]) {
        assert_eq!(
            p.descendants()
                .filter(|n| n.has_tag_name("step"))
                .map(|n| n.text().unwrap())
                .collect::<String>(),
            expected
        );
    }
    assert_eq!(
        doc.descendants()
            .filter(|n| n.has_tag_name("chord"))
            .count(),
        1
    );
    assert!(!result.contains("<backup>"));
}

#[test]
fn reference_excerpt_keeps_divisions_and_counts_extra_notes() {
    let dir = tempfile::tempdir().unwrap();
    let header = r#"<score-partwise><part-list><score-part id="x"><part-name>Test</part-name></score-part></part-list><part id="x">"#;
    let note = "<note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>";
    let attrs = "<attributes><divisions>4</divisions></attributes>";
    let reference = format!(
        "{header}<measure>{attrs}</measure><measure>{note}</measure><measure>{note}</measure></part></score-partwise>"
    );
    let predicted =
        format!("{header}<measure>{attrs}{note}{note}</measure></part></score-partwise>");
    let src = dir.path().join("scan.musicxml");
    let answer = dir.path().join("answer.musicxml");
    fs::write(&src, predicted).unwrap();
    fs::write(&answer, reference).unwrap();
    let r = Command::new(env!("CARGO_BIN_EXE_gpt-omr"))
        .arg(&src)
        .arg("--reference")
        .arg(&answer)
        .args(["--by-order", "--measures", "2-2"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(src.with_extension("comparison.json")).unwrap()).unwrap();
    assert_eq!(json["total"]["with_staff"], 1);
    assert_eq!(json["total"]["reference"], 1);
    assert_eq!(json["total"]["predicted"], 2);
}
