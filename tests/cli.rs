use lopdf::{Document, Object, Stream, dictionary};
use std::{fmt::Write, fs, path::Path, process::Command};

// Draw synthetic staves with one whole note each. No installed fonts or music files required.
fn fixture(path: &Path, voices: usize) {
    let mut doc = Document::with_version("1.5");
    let pages = doc.new_object_id();
    let font = doc.add_object(dictionary!{
        "Type"=>"Font", "Subtype"=>"Type1", "BaseFont"=>"Test+Chaconne", "Encoding"=>"MacRomanEncoding"
    });
    let mut ops = String::new();
    for i in 0..voices + 2 {
        let mid = 750 - i * 60;
        for y in (mid - 8..=mid + 8).step_by(4) {
            writeln!(ops, "20 {y} m 300 {y} l S").unwrap();
        }
        writeln!(
            ops,
            "BT /F 16 Tf 1 0 0 1 26 {} Tm (&) Tj 1 0 0 1 95 {mid} Tm (w) Tj ET",
            mid - 4
        )
        .unwrap();
    }
    let piano = 758 - voices * 60;
    let bottom = piano - 76;
    writeln!(
        ops,
        "20 758 m 20 {bottom} l S 300 {piano} m 300 {bottom} l S"
    )
    .unwrap();
    let stream = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type"=>"Page","Parent"=>pages,"MediaBox"=>vec![0.into(),0.into(),400.into(),800.into()],
        "Resources"=>dictionary!{"Font"=>dictionary!{"F"=>font}}, "Contents"=>stream
    });
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1
        }),
    );
    let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    doc.trailer.set("Root", root);
    doc.save(path).unwrap();
}

#[test]
fn choir_and_piano_with_and_without_divisi() {
    let dir = std::env::temp_dir().join(format!("gpt-omr-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("テスト.pdf");
    for voices in [4, 8] {
        fixture(&path, voices);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_gpt-omr"));
        cmd.arg(&path).arg("--out").arg(&dir);
        let result = cmd.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let xml = fs::read_to_string(dir.join("テスト.draft.musicxml")).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        assert_eq!(
            doc.descendants().filter(|n| n.has_tag_name("part")).count(),
            5
        );
        assert_eq!(
            doc.descendants()
                .filter(|n| n.has_tag_name("pitch"))
                .count(),
            voices + 2
        );
        let summary: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("テスト.draft.json")).unwrap()).unwrap();
        assert_eq!(summary["summary"]["notes"], voices + 2);
        assert_eq!(summary["summary"]["measures"], 1);
        let invalid = cmd.args(["--start", "2"]).output().unwrap();
        assert!(!invalid.status.success());
        assert!(String::from_utf8_lossy(&invalid.stderr).contains("Invalid PDF page range"));
    }
    fs::remove_dir_all(dir).unwrap();
}
