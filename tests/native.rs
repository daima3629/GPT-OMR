//! A generated raster fixture exercises the entire PDF-to-MusicXML path.
use jpeg_encoder::{ColorType, Encoder};
use lopdf::{Document, Stream, dictionary};
use std::{fs, process::Command};

#[test]
fn piano_has_one_part_and_two_staves() {
    check(2, 2, 1);
}
#[test]
fn six_staves_one_quarter_each() {
    check(6, 6, 4);
}

#[test]
fn four_staves_expand_shared_heads_into_unison() {
    check(4, 6, 3);
}

fn check(staves: usize, notes: usize, flats: usize) {
    let tmp = tempfile::tempdir().unwrap();
    let mut doc = Document::with_version("1.4");
    let input = tmp.path().join("notes.pdf");
    let width = 2256usize;
    let height = 1400usize;
    let mut pixels = vec![255u8; width * height];
    for i in 0..staves {
        let mid = 160 + i * 200;
        for l in 0..5 {
            let start = (mid - 32 + l * 16) * width;
            pixels[start + 90..start + 2060].fill(0);
            pixels[start + width + 90..start + width + 2060].fill(0);
        }
        for y in mid - 10..=mid + 10 {
            for x in 394..418 {
                let u = (x as f64 - 406.) / 16.;
                let v = (y as f64 - mid as f64 - 0.5) / 16.;
                if ((u + v * 0.5) / 0.578).powi(2) + (v / 0.505).powi(2) < 1. {
                    pixels[y * width + x] = 0;
                }
            }
        }
        for y in mid - 56..=mid {
            pixels[y * width + 414..y * width + 416].fill(0);
        }
    }
    for y in 128..=(staves - 1) * 200 + 193 {
        for x in [90, 2058] {
            pixels[y * width + x..y * width + x + 2].fill(0);
        }
    }
    let mut bytes = vec![];
    Encoder::new(&mut bytes, 96)
        .encode(&pixels, width as u16, height as u16, ColorType::Luma)
        .unwrap();
    let image = doc.add_object(Stream::new(
        dictionary! {
            "Type"=>"XObject","Subtype"=>"Image","Width"=>2256,"Height"=>1400,
            "BitsPerComponent"=>8,"ColorSpace"=>"DeviceGray","Filter"=>"DCTDecode"
        },
        bytes,
    ));
    let commands = doc.add_object(Stream::new(
        dictionary! {},
        b"q 2256 0 0 1400 0 0 cm /A Do Q".to_vec(),
    ));
    let parent = doc.new_object_id();
    let page = doc.add_object(dictionary! {
        "Type"=>"Page","Parent"=>parent,"Contents"=>commands,
        "Resources"=>dictionary!{"XObject"=>dictionary!{"A"=>image}},
        "MediaBox"=>vec![0.into(),0.into(),2256.into(),1400.into()]
    });
    doc.objects.insert(
        parent,
        dictionary! {"Type"=>"Pages","Count"=>1,"Kids"=>vec![page.into()]}.into(),
    );
    let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>parent});
    doc.trailer.set("Root", root);
    doc.save(&input).unwrap();
    let r = Command::new(env!("CARGO_BIN_EXE_gpt-omr"))
        .arg(&input)
        .args((staves == 2).then_some("--piano"))
        .args(["--native", "--meter", "1/4", "--fifths", "-1", "--out"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let xml = fs::read_to_string(tmp.path().join("notes-p1-1.native.musicxml")).unwrap();
    assert_eq!(
        xml.matches("<part id=").count(),
        if staves == 2 { 1 } else { 5 }
    );
    assert_eq!(xml.matches("<type>quarter</type>").count(), notes);
    assert_eq!(xml.matches("<alter>-1</alter>").count(), flats);
    assert_eq!(xml.matches("<pitch>").count(), notes);
}
