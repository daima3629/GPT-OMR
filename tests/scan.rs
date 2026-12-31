use jpeg_encoder::{ColorType, Encoder};
use lopdf::{Document, Object, Stream, dictionary};
use std::{fs, process::Command};

#[test]
fn indirect_dimensions_and_page_rotation() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("scan.PDF");
    let mut doc = Document::with_version("1.4");
    let mut pixels = vec![255u8; 320 * 240];
    for y in [40, 112] {
        for j in 0..5 {
            let offset = (y + j * 8) * 320;
            pixels[offset + 28..offset + 294].fill(0);
        }
    }
    for y in 40..145 {
        for x in [28, 150, 293] {
            pixels[y * 320 + x] = 0;
        }
    }
    let mut bytes = vec![];
    Encoder::new(&mut bytes, 95)
        .encode(&pixels, 320, 240, ColorType::Luma)
        .unwrap();
    let width = doc.add_object(320);
    let height = doc.add_object(240);
    let image = doc.add_object(Stream::new(
        dictionary! {
            "Type"=>"XObject","Subtype"=>"Image","Width"=>width,"Height"=>height,
            "BitsPerComponent"=>8,"ColorSpace"=>"DeviceGray","Filter"=>"DCTDecode"
        },
        bytes,
    ));
    let resources = doc.add_object(dictionary! {"XObject"=>dictionary!{"Im"=>image}});
    let content = doc.add_object(Stream::new(
        dictionary! {},
        b"q 320 0 0 240 0 0 cm /Im Do Q".to_vec(),
    ));
    let parent = doc.new_object_id();
    let mut pages: Vec<Object> = vec![];
    for angle in [0, 180] {
        let page = doc.add_object(dictionary! {
            "Type"=>"Page","Rotate"=>angle,"Parent"=>parent,"Contents"=>content,
            "MediaBox"=>vec![0.into(),0.into(),320.into(),240.into()]
        });
        pages.push(page.into());
    }
    doc.objects.insert(
        parent,
        Object::Dictionary(dictionary! {
            "Type"=>"Pages","Resources"=>resources,"Count"=>2,"Kids"=>pages
        }),
    );
    let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>parent});
    doc.trailer.set("Root", root);
    doc.save(&path).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_gpt-omr"))
        .arg(&path)
        .arg("--out")
        .arg(temp.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join("scan-p1-2.layout.json")).unwrap())
            .unwrap();
    let pages = &report["pages"];
    assert_eq!(pages[0]["staves"][0]["mid"], 56.0);
    assert_eq!(pages[1]["staves"][0]["mid"], 111.0);
    #[cfg(unix)]
    check_bundle(&path, temp.path());
    for i in 0..2 {
        assert_eq!(pages[i]["systems"].as_array().unwrap().len(), 1);
        assert_eq!(
            pages[i]["systems"][0]["bar_ends"].as_array().unwrap().len(),
            2
        );
    }
}

// Exercise the app-bundle path and MusicXML handoff without installing
// a third-party engine or sending a score to a network service.
#[cfg(unix)]
fn check_bundle(pdf: &std::path::Path, dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let bundle = dir.join("Test app.app");
    let bin = bundle.join("Contents/MacOS/Audiveris");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::write(&bin,r#"#!/bin/sh
set -eu
while [ "$1" != "-output" ]; do shift; done
test -s "$4"
mkdir -p "$2"
echo '<score-partwise><part id="P"><measure><attributes><divisions>1</divisions></attributes><note><pitch><step>C</step><octave>4</octave></pitch><duration>6</duration></note></measure></part></score-partwise>' > "$2/score.xml"
"#).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_gpt-omr"))
        .arg(pdf)
        .arg("--out")
        .arg(dir)
        .arg("--audiveris")
        .arg(bundle)
        .args(["--meter", "12/8", "--end", "1"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        fs::read_to_string(dir.join("scan-p1-1.draft.musicxml"))
            .unwrap()
            .contains("<beats>12</beats>")
    );
}
