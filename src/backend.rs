//! Optional, local Audiveris adapter. No score data leaves the computer.
use crate::scan::{self, Layout};
use anyhow::{Context, Result, ensure};
use jpeg_decoder::{Decoder, PixelFormat};
use lopdf::{Document, Object, Stream, dictionary};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Rewrap the selected JPEGs without another lossy encoding pass. In
/// particular, discard background PDF text, overlays and non-musical pages.
fn prepare(source: &Document, layouts: &[Layout], dst: &Path) -> Result<()> {
    let pages = source.get_pages();
    let mut doc = Document::with_version("1.5");
    let parent = doc.new_object_id();
    let mut kids: Vec<Object> = vec![];
    for layout in layouts {
        let page = source.get_dictionary(pages[&layout.page])?;
        let original = page
            .get_deref(b"MediaBox", source)
            .and_then(Object::as_array)
            .ok()
            .and_then(|v| {
                let [x, y, u, v] = v.as_slice() else {
                    return None;
                };
                let w = (u.as_float().ok()? - x.as_float().ok()?) as f64;
                let h = (v.as_float().ok()? - y.as_float().ok()?) as f64;
                Some(if layout.rotation % 180 == 0 {
                    (w, h)
                } else {
                    (h, w)
                })
            });
        let (w, h, top, bottom) = layout.region(original)?;
        let data = scan::jpeg(source, pages[&layout.page])?;
        let mut decoder = Decoder::new(data);
        decoder.read_info()?;
        let info = decoder.info().context("Missing JPEG header")?;
        let color = if info.pixel_format == PixelFormat::L8 {
            "DeviceGray"
        } else {
            "DeviceRGB"
        };
        let image = doc.add_object(Stream::new(
            dictionary! {
                "Type"=>"XObject","Subtype"=>"Image","Filter"=>"DCTDecode",
                "Width"=>i64::from(info.width),"Height"=>i64::from(info.height),
                "BitsPerComponent"=>8,"ColorSpace"=>color
            },
            data.to_vec(),
        ));
        let matrix = match layout.rotation {
            90 => format!("0 -{h:.4} {w:.4} 0 0 {bottom:.4}"),
            180 => format!("-{w:.4} 0 0 -{h:.4} {w:.4} {bottom:.4}"),
            270 => format!("0 {h:.4} -{w:.4} 0 {w:.4} {:.4}", bottom - h),
            _ => format!("{w:.4} 0 0 {h:.4} 0 {:.4}", bottom - h),
        };
        let ops = format!("q {matrix} cm /Scan Do Q");
        let content = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let page = doc.add_object(dictionary! {
            "Type"=>"Page","Parent"=>parent,"Contents"=>content,
            "MediaBox"=>vec![0.into(),0.into(),(w as f32).into(),((bottom-top) as f32).into()],
            "Resources"=>dictionary!{"XObject"=>dictionary!{"Scan"=>image}}
        });
        kids.push(page.into());
    }
    doc.objects.insert(
        parent,
        Object::Dictionary(dictionary! {
            "Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids
        }),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>parent});
    doc.trailer.set("Root", catalog);
    doc.save(dst)?;
    Ok(())
}

fn program(path: &Path) -> Result<Command> {
    // Accept a dragged macOS app bundle as well as the binary inside it.
    if path.is_dir() && path.extension().is_some_and(|e| e == "app") {
        let dir = path.join("Contents/MacOS");
        for name in ["Audiveris", "audiveris"] {
            let exe = dir.join(name);
            if exe.is_file() {
                return Ok(Command::new(exe));
            }
        }
        anyhow::bail!(
            "Cannot find Audiveris inside {}. Specify its executable.",
            dir.display()
        );
    }
    // Windows GUI launchers may detach before the batch export completes.
    #[cfg(windows)]
    if let Some(root) = path.parent()
        && path
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Audiveris.exe"))
        && root.join("app/audiveris.jar").is_file()
        && root.join("runtime/bin/java.exe").is_file()
    {
        let mut cmd = Command::new(root.join("runtime/bin/java.exe"));
        cmd.args([
            "-Djava.awt.headless=true",
            "-Xmx3200m",
            "--add-exports=java.desktop/sun.awt.image=ALL-UNNAMED",
            "-cp",
        ])
        .arg(root.join("app/*"))
        .arg("org.audiveris.omr.Main");
        return Ok(cmd);
    }
    Ok(Command::new(path))
}

fn suffix(base: &Path, ext: &str) -> PathBuf {
    let mut name = base.as_os_str().to_owned();
    name.push(ext);
    name.into()
}

pub fn transcribe(
    exe: &Path,
    source: &Document,
    layouts: &[Layout],
    base: &Path,
    meter: Option<(u32, u32)>,
) -> Result<()> {
    let temp = tempfile::Builder::new().prefix("gpt-omr-").tempdir()?;
    let pdf = temp.path().join("score.pdf");
    let out = temp.path().join("result");
    prepare(source, layouts, &pdf)?;
    let log_path = suffix(base, ".audiveris.log");
    let log = fs::File::create(&log_path)?;
    eprintln!(
        "Transcribing {} pages, see {}",
        layouts.len(),
        log_path.display()
    );
    let status = program(exe)?
        .args([
            "-batch",
            "-transcribe",
            "-export",
            "-constant",
            "org.audiveris.omr.sheet.BookManager.useCompression=false",
            "-output",
        ])
        .arg(&out)
        .arg("--")
        .arg(&pdf)
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()
        .with_context(|| format!("Cannot start Audiveris at {}", exe.display()))?;
    ensure!(
        status.success(),
        "Audiveris failed ({status}). See {}",
        log_path.display()
    );
    let mut files = vec![];
    for entry in fs::read_dir(&out)
        .with_context(|| format!("Missing Audiveris results. See {}", log_path.display()))?
    {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|s| s == "xml" || s == "musicxml")
        {
            files.push(path)
        }
    }
    ensure!(
        files.len() == 1,
        "Expected a single MusicXML score. Found {}. Try a smaller page range. See {}",
        files.len(),
        log_path.display()
    );
    let xml = fs::read_to_string(&files[0])?;
    let (xml, report) = crate::audit::check(&xml, layouts, meter)?;
    fs::write(
        suffix(base, ".draft.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    let path = suffix(base, ".draft.musicxml");
    fs::write(&path, &xml)?;
    println!(
        "{} {} (unverified draft)",
        path.display(),
        report["summary"]
    );
    crate::reconcile::run(&path, layouts, &suffix(base, ".refined.musicxml"), meter)
}
