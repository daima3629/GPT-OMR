//! Emit MusicXML 4.0 using only fixed labels and numeric data.
use crate::{
    layout::NAMES,
    recognition::{Event, Measure, step},
};
use std::{collections::BTreeMap, fmt::Write};

pub(crate) fn note(
    out: &mut String,
    e: &Event,
    staff: usize,
    voice: usize,
    chord: bool,
    scale: u32,
    ticks: u32,
) {
    out.push_str("<note>");
    if chord {
        out.push_str("<chord/>")
    }
    if let Some(p) = e.pitch {
        write!(out, "<pitch><step>{}</step>", step(p)).unwrap();
        if e.alter != 0 {
            write!(out, "<alter>{}</alter>", e.alter).unwrap();
        }
        write!(out, "<octave>{}</octave></pitch>", p / 7).unwrap();
    } else if e.symbol == '!' {
        out.push_str(r#"<rest measure="yes"/>"#)
    } else {
        out.push_str("<rest/>")
    }
    write!(out, "<duration>{ticks}</duration>").unwrap();
    if e.tied_in {
        out.push_str(r#"<tie type="stop"/>"#)
    }
    if e.tied_out {
        out.push_str(r#"<tie type="start"/>"#)
    }
    write!(out, "<voice>{voice}</voice>").unwrap();
    if e.symbol != '!' {
        let base = if e.dotted {
            e.duration * 2 / 3
        } else {
            e.duration
        };
        let base = if e.triplet { base * 3 / 2 } else { base };
        let kind = match base / scale {
            32 => "whole",
            16 => "half",
            8 => "quarter",
            4 => "eighth",
            2 => "16th",
            _ => "32nd",
        };
        write!(out, "<type>{kind}</type>").unwrap();
        if e.dotted {
            out.push_str("<dot/>")
        }
        if e.triplet {
            out.push_str("<time-modification><actual-notes>3</actual-notes><normal-notes>2</normal-notes></time-modification>");
        }
    }
    if e.symbol == '¿' {
        out.push_str("<notehead>x</notehead>")
    } else if e.symbol == '⊗' {
        out.push_str("<notehead>circle-x</notehead>")
    } else if e.symbol == '◇' {
        out.push_str(r#"<notehead filled="no">diamond</notehead>"#)
    }
    write!(out, "<staff>{staff}</staff>").unwrap();
    if e.tied_in || e.tied_out {
        out.push_str("<notations>");
        if e.tied_in {
            out.push_str(r#"<tied type="stop"/>"#)
        }
        if e.tied_out {
            out.push_str(r#"<tied type="start"/>"#)
        }
        out.push_str("</notations>");
    }
    out.push_str("</note>\n");
}

fn voices(out: &mut String, m: &Measure, part: usize, count: usize) {
    let mut lanes: BTreeMap<_, Vec<&Event>> = BTreeMap::new();
    for staff in 1..=count {
        lanes.insert((staff, 1), vec![]);
    }
    for e in &m.events {
        let r = &m.rows[e.lane];
        if r.part == part {
            lanes.entry((r.sub, e.voice)).or_default().push(e)
        }
    }
    let stride = lanes.keys().map(|k| k.1).max().unwrap_or(0).max(4);
    let mut cursor = 0;
    for ((staff, v), mut entries) in lanes {
        if cursor > 0 {
            writeln!(out, "<backup><duration>{cursor}</duration></backup>").unwrap();
        }
        cursor = 0;
        let voice = (staff - 1) * stride + v;
        if entries.is_empty() {
            cursor = m.length();
            writeln!(out,r#"<note print-object="no"><rest measure="yes"/><duration>{cursor}</duration><voice>{voice}</voice><staff>{staff}</staff></note>"#).unwrap();
        }
        entries.sort_by(|a, b| a.start.cmp(&b.start).then(a.y.total_cmp(&b.y)));
        let mut onset = None;
        for e in entries {
            if e.start > cursor {
                writeln!(out,"<forward><duration>{}</duration><voice>{voice}</voice><staff>{staff}</staff></forward>",e.start-cursor).unwrap();
            }
            note(
                out,
                e,
                m.rows[e.row].sub,
                voice,
                onset == Some(e.start) && e.pitch.is_some(),
                m.tick_scale,
                e.duration,
            );
            cursor = e.start + e.duration;
            onset = Some(e.start);
        }
    }
}

fn track(out: &mut String, part: usize, count: usize, measures: &[Measure]) {
    writeln!(out, r#"<part id="P{}">"#, part + 1).unwrap();
    let mut clefs = vec![' '; count];
    let mut previous: Option<&Measure> = None;
    for (i, m) in measures.iter().enumerate() {
        writeln!(out, r#"<measure number="{}">"#, i + 1).unwrap();
        let new_system = previous.is_none_or(|p| p.page != m.page || p.system != m.system);
        if new_system && let Some(p) = previous {
            out.push_str(if p.page != m.page {
                r#"<print new-page="yes"/>"#
            } else {
                r#"<print new-system="yes"/>"#
            });
        }
        let mut attrs = String::new();
        if previous.is_none_or(|prev| prev.tick_scale != m.tick_scale) {
            write!(attrs, "<divisions>{}</divisions>", 8 * m.tick_scale).unwrap();
        }
        if previous.is_none_or(|p| p.fifths != m.fifths) {
            write!(attrs, "<key><fifths>{}</fifths></key>", m.fifths).unwrap();
        }
        if previous.is_none_or(|p| p.meter != m.meter) {
            write!(
                attrs,
                "<time><beats>{}</beats><beat-type>{}</beat-type></time>",
                m.meter.0, m.meter.1
            )
            .unwrap();
        }
        if i == 0 && count > 1 {
            write!(attrs, "<staves>{count}</staves>").unwrap();
        }
        let row = |sub| m.rows.iter().find(|r| r.part == part && r.sub == sub);
        for (j, last) in clefs.iter_mut().enumerate() {
            let staff = j + 1;
            let symbol =
                row(staff)
                    .map(|r| r.clef(m.left))
                    .unwrap_or_else(|| match (*last, part) {
                        (' ', 2) => 'V',
                        (' ', 3) => '?',
                        (' ', _) => '&',
                        (value, _) => value,
                    });
            if *last != symbol {
                let (sign, line) = if symbol == '?' { ('F', 4) } else { ('G', 2) };
                write!(
                    attrs,
                    r#"<clef number="{staff}"><sign>{sign}</sign><line>{line}</line>"#
                )
                .unwrap();
                if symbol == 'V' {
                    attrs.push_str("<clef-octave-change>-1</clef-octave-change>")
                }
                attrs.push_str("</clef>");
                *last = symbol;
            }
        }
        if new_system {
            for sub in 1..=count {
                let visible = if row(sub).is_some() { "yes" } else { "no" };
                write!(attrs,r#"<staff-details number="{sub}" print-object="{visible}"><staff-lines>5</staff-lines></staff-details>"#).unwrap();
            }
        }
        if !attrs.is_empty() {
            writeln!(out, "<attributes>{attrs}</attributes>").unwrap();
        }
        voices(out, m, part, count);
        out.push_str("</measure>\n");
        previous = Some(m);
    }
    out.push_str("</part>\n");
}

pub fn export(measures: &[Measure]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
<defaults>
<scaling><millimeters>5</millimeters><tenths>40</tenths></scaling>
<page-layout><page-height>2376</page-height><page-width>1680</page-width>
<page-margins type="both"><left-margin>70</left-margin><right-margin>70</right-margin><top-margin>70</top-margin><bottom-margin>70</bottom-margin></page-margins></page-layout>
<staff-layout><staff-distance>55</staff-distance></staff-layout>
</defaults>
<part-list>
"#,
    );
    let mut counts = [0; 5];
    for r in measures.iter().flat_map(|m| &m.rows) {
        counts[r.part] = counts[r.part].max(r.sub);
    }
    for (i, &name) in NAMES.iter().enumerate() {
        if counts[i] > 0 {
            let abbr = ["S", "A", "T", "B", "Pf"][i];
            writeln!(out,r#"<score-part id="P{}"><part-name>{name}</part-name><part-abbreviation>{abbr}</part-abbreviation></score-part>"#,i+1).unwrap();
        }
    }
    out.push_str("</part-list>\n");
    for (part, count) in counts.into_iter().enumerate() {
        if count > 0 {
            track(&mut out, part, count, measures)
        }
    }
    out.push_str("</score-partwise>\n");
    out
}
