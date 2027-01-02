mod audit;
mod backend;
mod clefs;
mod compare;
mod heads;
mod keys;
mod layout;
mod musicxml;
mod native;
mod pdf;
mod pulse;
mod recognition;
mod reconcile;
mod recover;
mod repair;
mod rhythm;
mod scan;
mod split;
mod spoken;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use lopdf::Document;
use serde_json::json;
use std::{fs, path::PathBuf};

#[derive(Parser)]
#[command(
    version,
    about = "Read Chaconne scores and JPEG scans locally, with optional Audiveris integration"
)]
struct Args {
    /// Input PDF, or predicted MusicXML when using --reference.
    input: PathBuf,
    /// Experimental standalone recognition of fixed-layout SATB + piano JPEG scans.
    #[arg(long,conflicts_with_all=["audiveris","refine","repair","reference","split_satb"])]
    native: bool,
    /// Read two-staff piano systems as a single part.
    #[arg(long, requires = "native")]
    piano: bool,
    /// Key signature for --native, from -7 (flats) to 7 (sharps).
    #[arg(long,requires="native",allow_hyphen_values=true,value_parser=clap::value_parser!(i32).range(-7..=7))]
    fifths: Option<i32>,
    /// Split the first two vocal parts of a condensed MusicXML draft into SATB.
    #[arg(long, conflicts_with_all=["start","end","out","reference","audiveris","meter","repair","refine"])]
    split_satb: bool,
    /// Repair unambiguous measure rests and overlapping voices in a MusicXML draft.
    #[arg(long, conflicts_with_all=["start","end","out","reference","audiveris","meter"])]
    repair: bool,
    /// Compare the input MusicXML against a reference MusicXML.
    #[arg(long, conflicts_with_all=["start", "end", "out"])]
    reference: Option<PathBuf>,
    /// Match the same number of parts by document order, even with duplicate names.
    #[arg(long, requires = "reference")]
    by_order: bool,
    /// Inclusive reference measure indices for an excerpt, e.g. 14-18.
    #[arg(long,requires="reference",value_parser=compare::range)]
    measures: Option<(usize, usize)>,
    /// Recheck an existing transcription against the selected scan pages.
    #[arg(long,conflicts_with_all=["audiveris","repair","reference"],value_name="MUSICXML")]
    refine: Option<PathBuf>,
    /// Run a local Audiveris executable or macOS .app on scan pages.
    #[arg(long, conflicts_with = "reference", value_name = "EXECUTABLE")]
    audiveris: Option<PathBuf>,
    /// Supply an initial time signature for scans, e.g. 12/8.
    #[arg(long, value_parser=audit::meter,conflicts_with="reference")]
    meter: Option<(u32, u32)>,
    /// First PDF page, counted from 1.
    #[arg(long, default_value_t = 1)]
    start: u32,
    /// Last PDF page, inclusive.
    #[arg(long)]
    end: Option<u32>,
    #[arg(long, default_value = "output/local-omr")]
    out: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        args.meter.is_none() || args.audiveris.is_some() || args.refine.is_some() || args.native,
        "--meter requires --audiveris, --native or --refine"
    );
    if args.repair {
        return repair::run(&args.input);
    }
    if args.split_satb {
        return split::run(&args.input);
    }
    if let Some(reference) = args.reference {
        return compare::run(&reference, &args.input, args.by_order, args.measures);
    }
    let begin = std::time::Instant::now();
    let doc = Document::load(&args.input).context("Cannot read PDF")?;
    let pages = doc.get_pages();
    let end = args.end.unwrap_or(pages.len() as u32);
    ensure!(
        args.start >= 1 && args.start <= end && end <= pages.len() as u32,
        "Invalid PDF page range"
    );
    let mut measures = vec![];
    let mut scans = vec![];
    let mut state = recognition::State::default();
    let mut systems = 0;
    for (&number, &id) in pages.range(args.start..=end) {
        if let Some(page) = pdf::extract(&doc, id)? {
            for (i, system) in layout::systems(&page)
                .with_context(|| format!("Page {number}"))?
                .into_iter()
                .enumerate()
            {
                measures.extend(recognition::recognize(
                    &page,
                    number,
                    i + 1,
                    system,
                    &mut state,
                )?);
                systems += 1;
            }
        } else {
            scans.push(scan::inspect(&doc, id, number).with_context(|| format!("Page {number}"))?);
        }
    }
    ensure!(
        scans.is_empty() || measures.is_empty(),
        "Mixed PDF formats: select a uniform page range"
    );
    let mut name = args
        .input
        .file_stem()
        .context("Missing PDF name")?
        .to_string_lossy()
        .into_owned();
    if args.start != 1 || args.end.is_some() || !scans.is_empty() {
        name.push_str(&format!("-p{}-{end}", args.start))
    }
    fs::create_dir_all(&args.out)?;
    if !scans.is_empty() {
        if args.piano {
            ensure!(
                scans.iter().all(|p| !p.systems.is_empty()
                    && p.systems.iter().all(|s| s.last_staff == s.first_staff + 1)),
                "--piano requires two staves per system"
            );
        }
        let path = args.out.join(format!("{name}.layout.json"));
        fs::write(
            &path,
            serde_json::to_vec_pretty(&json!({"status":"layout-only","pages":scans}))?,
        )?;
        if args.native {
            ensure!(
                args.piano
                    || !scans
                        .iter()
                        .any(|p| p.systems.iter().any(|s| s.last_staff == s.first_staff + 1)),
                "For two-staff piano scores use --native --piano"
            );
            return native::run(
                &scans,
                args.meter.or_else(|| scans.first()?.systems.first()?.meters.first().copied().flatten())
                    .context("Could not read initial time signature. Specify --meter, for example --meter 4/4")?,
                args.fifths,
                &args.out.join(format!("{name}.native.musicxml")),
            );
        }
        if let Some(existing) = args.refine {
            return reconcile::run(
                &existing,
                &scans,
                &args.out.join(format!("{name}.refined.musicxml")),
                args.meter,
            );
        }
        if let Some(program) = args.audiveris {
            return backend::transcribe(&program, &doc, &scans, &args.out.join(name), args.meter);
        }
        println!(
            "Scan layout only: {}. To transcribe, add --native or --audiveris <EXECUTABLE>.",
            path.display()
        );
        return Ok(());
    }
    ensure!(args.refine.is_none(), "--refine requires scanned pages");
    ensure!(!args.native, "--native requires scanned pages");
    rhythm::connect_ties(&mut measures);
    let notes = measures
        .iter()
        .flat_map(|m| &m.events)
        .filter(|e| e.pitch.is_some())
        .count();
    ensure!(notes > 0, "No supported pitched notes found");
    let details: Vec<_> = measures
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let staves: Vec<_> = m
                .rows
                .iter()
                .map(|r| format!("{} {}", layout::NAMES[r.part], r.sub))
                .collect();
            json!({"page":m.page,"system":m.system,"measure":i+1,"x_points":[m.left,m.right],
            "meter":m.meter,"fifths":m.fifths,"staves":staves,"warnings":m.warnings})
        })
        .collect();
    ensure!(!args.piano, "--piano requires a scanned PDF");
    let summary = json!({"pages":end-args.start+1,"seconds":begin.elapsed().as_secs_f64(),"systems":systems,"measures":measures.len(),"notes":notes,
        "flagged_measures":measures.iter().filter(|m|!m.warnings.is_empty()).count()});
    let path = args.out.join(format!("{name}.draft.musicxml"));
    let report = json!({"status":"draft","summary":summary,"measures":details});
    fs::write(
        path.with_extension("json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    fs::write(&path, musicxml::export(&measures))?;
    println!("{} {summary}", path.display());
    Ok(())
}
