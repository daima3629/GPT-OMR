//! Staff layout for scanned pages with a single full-page image.
use anyhow::{Context, Result, ensure};
use jpeg_decoder::{Decoder, PixelFormat};
use lopdf::{Document, ObjectId};
use serde::Serialize;

#[derive(Serialize)]
pub struct Layout {
    pub page: u32,
    pub rotation: i64,
    pub width: usize,
    pub height: usize,
    pub staves: Vec<Row>,
    pub systems: Vec<System>,
    pairs: Vec<Pair>,
}

#[derive(Serialize, Debug)]
pub struct System {
    pub left_bar: Option<usize>,
    pub first_staff: usize,
    pub last_staff: usize,
    pub bar_ends: Vec<usize>,
    pub signatures: Vec<Option<i32>>,
    pub meters: Vec<Option<(u32, u32)>>,
    #[serde(skip)]
    pub meter_positions: Vec<Option<f64>>,
    pub trailing_cancellation: bool,
}

// Find vertical strokes between adjacent staves. Allow a pixel of skew
// either way and disregard the outermost scan borders.
fn strokes(pixels: &[u8], width: usize, a: &Row, b: &Row) -> Vec<usize> {
    let top = a.mid as usize;
    let bottom = b.mid as usize;
    let mut coverage = vec![0usize; width];
    for row in pixels[top * width..bottom * width].chunks_exact(width) {
        for (v, window) in coverage[1..].iter_mut().zip(row.windows(3)) {
            *v += usize::from(window[1] < 172 || window[0] < 172 || window[2] < 172);
        }
    }
    let margin = (width * 3 / 100).max(1);
    let mut found = vec![];
    let mut prev = None;
    for (x, &hits) in coverage
        .iter()
        .enumerate()
        .take(width - margin)
        .skip(margin)
    {
        if hits * 100 > 86 * (bottom - top) {
            if prev.is_none_or(|p| x > p + 4) {
                found.push(x);
            }
            prev = Some(x);
        }
    }
    found
}

fn systems(pixels: &[u8], width: usize, rows: &[Row]) -> Vec<System> {
    let mut groups = vec![];
    let mut first = 0;
    let mut ends = vec![];
    let mut left_bar = None;
    for (i, pair) in rows.windows(2).enumerate() {
        let lines = strokes(pixels, width, &pair[0], &pair[1]);
        let left = lines.first().copied().filter(|&x| x < width / 3);
        if let Some(x) = left {
            // A grand staff usually has a full-height bar at every measure.
            // Ignore the brace/bracket near the system bar and merge doubles.
            let gap = pair[0].gap.max(pair[1].gap);
            let mut bars = vec![];
            let mut last = x;
            for pos in lines {
                if (pos - x) as f64 > 5. * gap && (pos - last) as f64 > 1.5 * gap {
                    bars.push(pos);
                    last = pos;
                }
            }
            if bars.len() >= ends.len() {
                left_bar = Some(x);
                ends = bars;
            }
        } else {
            groups.push(System {
                left_bar: left_bar.take(),
                first_staff: first + 1,
                last_staff: i + 1,
                bar_ends: std::mem::take(&mut ends),
                signatures: vec![],
                meters: vec![],
                meter_positions: vec![],
                trailing_cancellation: false,
            });
            first = i + 1;
        }
    }
    if first < rows.len() {
        groups.push(System {
            left_bar,
            first_staff: first + 1,
            last_staff: rows.len(),
            bar_ends: ends,
            signatures: vec![],
            meters: vec![],
            meter_positions: vec![],
            trailing_cancellation: false,
        });
    }
    for group in &mut groups {
        // A stem or an ink streak between piano staves is not enough:
        // check for aligned barlines on the upper staves, too.
        let staves = &rows[group.first_staff - 1..group.last_staff];
        if let [upper, lower] = staves {
            // A long stem can bridge the gap between piano staves. A
            // barline must also extend to the outer lines of both staves.
            group.bar_ends.retain(|&x| {
                [upper, lower].iter().all(|r| {
                    let start = (r.mid - 1.85 * r.gap).max(0.) as usize;
                    let end = ((r.mid + 1.85 * r.gap) as usize).min(pixels.len() / width);
                    let radius = (r.gap * 0.6).ceil() as usize;
                    (x.saturating_sub(radius)..(x + radius + 1).min(width)).any(|col| {
                        let hits = (start..end)
                            .filter(|&y| pixels[y * width + col] < 172)
                            .count();
                        hits * 4 >= 3 * (end - start)
                    })
                })
            });
        }
        if staves.len() >= 4 {
            let upper = &staves[..staves.len() - 2];
            group.bar_ends.retain(|&x| {
                let votes = upper
                    .iter()
                    .filter(|r| {
                        let radius = (1.5 * r.gap).ceil() as usize;
                        let y0 = (r.mid - 1.8 * r.gap).max(0.) as usize;
                        let y1 = ((r.mid + 1.8 * r.gap) as usize).min(pixels.len() / width);
                        (x.saturating_sub(radius)..(x + radius + 1).min(width)).any(|col| {
                            let hits = (y0..y1).filter(|y| pixels[y * width + col] < 172).count();
                            hits * 4 >= (y1 - y0) * 3
                        })
                    })
                    .count();
                (votes * 2 > upper.len() || (upper.len() == 2 && votes == 1))
                    && x < width * 95 / 100
            });
        }
    }
    groups
}
impl Layout {
    pub fn has_piano_ossia(&self, s: &System) -> bool {
        s.last_staff + 1 - s.first_staff == 8
            && self.pairs.iter().any(|p| {
                p.ossia_candidate == [s.first_staff + 4, s.first_staff + 5]
                    && p.main_candidate == [s.last_staff - 1, s.last_staff]
            })
    }

    /// Keep seven staff spaces above and below the outer staves. Preserve
    /// the whole page whenever detection is too sparse to trust the bounds.
    pub fn region(&self, original: Option<(f64, f64)>) -> Result<(f64, f64, f64, f64)> {
        ensure!(
            !self.staves.is_empty(),
            "Page {}: no staves detected",
            self.page
        );
        let space = median(self.staves.iter().map(|s| s.gap).collect());
        let mut top = 0.0;
        let mut bottom = self.height as f64;
        if self.staves[0].mid > 0.35 * self.height as f64
            && self.staves.iter().all(|s| s.strips.len() >= 6)
        {
            top = (self.staves[0].mid - 7. * space).max(0.);
            bottom = bottom.min(self.staves.last().unwrap().mid + 7. * space);
        }
        // Preserve the native resolution when the staff spacing is legible.
        if let Some((w, h)) = original {
            let scale = h / self.height as f64;
            if (13.0..=24.0).contains(&(space * scale * 300. / 72.))
                && (w / self.width as f64 / scale - 1.).abs() < 0.1
            {
                return Ok((w, h, top * scale, bottom * scale));
            }
        }
        let factor = 17. * 72. / (300. * space);
        Ok((
            self.width as f64 * factor,
            self.height as f64 * factor,
            top * factor,
            bottom * factor,
        ))
    }
}
#[derive(Serialize, Clone)]
pub struct Row {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tie_candidates: Vec<(f64, f64, f64)>,
    pub incoming_arc: Option<(f64, f64)>,
    pub outgoing_arc: Option<(f64, f64)>,
    pub mid: f64,
    pub gap: f64,
    strips: Vec<usize>,
    #[serde(skip)]
    pub centers: Vec<(f64, f64)>,
    #[serde(skip)]
    pub grid: Vec<(f64, f64)>,
    pub treble_clef: bool,
    pub clef_changes: Vec<(f64, char)>,
    pub whole_heads: Vec<crate::heads::Head>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub crosses: Vec<crate::heads::Cross>,
    pub stemmed: Vec<crate::heads::Stemmed>,
    pub rests: Vec<crate::heads::Rest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub measure_rests: Vec<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub small_heads: Vec<crate::heads::Head>,
}
#[derive(Serialize)]
struct Pair {
    ossia_candidate: [usize; 2],
    main_candidate: [usize; 2],
}

struct Candidate {
    mid: f64,
    gap: f64,
    strip: usize,
    strength: f64,
}

fn candidates(image: &[u8], width: usize) -> Vec<Candidate> {
    let mut result = vec![];
    for strip in 0..16 {
        let (left, right) = (strip * width / 16, (strip + 1) * width / 16);
        let projection: Vec<_> = image
            .chunks_exact(width)
            .map(|row| {
                row[left..right].iter().filter(|&&v| v < 160).count() as f64 / (right - left) as f64
            })
            .collect();
        let peaks: Vec<_> = projection
            .windows(3)
            .enumerate()
            .filter(|(_, w)| w[1] > 0.28 && w[1] > w[0] && w[1] >= w[2])
            .map(|(i, _)| i + 1)
            .collect();
        for (i, &first) in peaks.iter().enumerate() {
            for &end in peaks[i + 1..].iter().take_while(|&&y| y <= first + 44) {
                if end < first + 19 {
                    continue;
                }
                let gap = (end - first) as f64 / 4.;
                let mut sum = 0.;
                for line in 0..5 {
                    let target = first as f64 + gap * line as f64;
                    let nearest = peaks[i..]
                        .iter()
                        .take_while(|&&p| p <= end)
                        .min_by(|&&a, &&b| {
                            (a as f64 - target)
                                .abs()
                                .total_cmp(&(b as f64 - target).abs())
                        })
                        .unwrap();
                    if (*nearest as f64 - target).abs() > 1.2 {
                        sum = 0.;
                        break;
                    }
                    sum += projection[*nearest];
                }
                if sum > 2. {
                    result.push(Candidate {
                        mid: (first + end) as f64 / 2.,
                        gap,
                        strip,
                        strength: sum,
                    });
                }
            }
        }
    }
    result
}
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    (v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.
}
fn layout(page: u32, image: &[u8], width: usize) -> Layout {
    let mut points = candidates(image, width);
    points.sort_by(|a, b| b.strength.total_cmp(&a.strength));
    let mut groups: Vec<Vec<Candidate>> = vec![];
    for c in points {
        if let Some(group) = groups
            .iter_mut()
            .find(|g| (g[0].mid - c.mid).abs() < 8. && (g[0].gap - c.gap).abs() < 0.9)
        {
            if !group.iter().any(|a| a.strip == c.strip) {
                group.push(c)
            }
        } else {
            groups.push(vec![c])
        }
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.len()));
    let mut staves: Vec<Row> = vec![];
    for group in groups.iter().filter(|g| g.len() >= 4) {
        let mid = median(group.iter().map(|c| c.mid).collect());
        let gap = median(group.iter().map(|c| c.gap).collect());
        if staves
            .iter()
            .any(|r| (r.mid - mid).abs() < 4.5 * r.gap.max(gap))
        {
            continue;
        }
        let mut strips: Vec<_> = group.iter().map(|c| c.strip).collect();
        strips.sort_unstable();
        let mut centers: Vec<_> = group
            .iter()
            .map(|c| ((c.strip as f64 + 0.5) * width as f64 / 16., c.mid))
            .collect();
        centers.sort_by(|a, b| a.0.total_cmp(&b.0));
        staves.push(Row {
            tie_candidates: vec![],
            incoming_arc: None,
            outgoing_arc: None,
            mid,
            gap,
            strips,
            centers,
            grid: vec![],
            treble_clef: false,
            clef_changes: vec![],
            whole_heads: vec![],
            crosses: vec![],
            stemmed: vec![],
            rests: vec![],
            measure_rests: vec![],
            small_heads: vec![],
        });
    }
    staves.sort_by(|a, b| a.mid.total_cmp(&b.mid));
    let mut pairs = vec![];
    if staves.len() >= 4 {
        let regular = median(staves.iter().map(|r| r.gap).collect());
        for (i, w) in staves.windows(4).enumerate() {
            if w[0].gap.max(w[1].gap) < regular * 0.88
                && w[2].gap.min(w[3].gap) > regular * 0.9
                && w[1].mid - w[0].mid < regular * 15.
            {
                pairs.push(Pair {
                    ossia_candidate: [i + 1, i + 2],
                    main_candidate: [i + 3, i + 4],
                });
            }
        }
    }
    Layout {
        page,
        rotation: 0,
        width,
        height: image.len() / width,
        systems: systems(image, width, &staves),
        staves,
        pairs,
    }
}

// Image metadata such as /Height can be an indirect PDF object. Only the
// encoded stream is needed for JPEG. Resolve metadata separately for fax.
fn image(doc: &Document, id: ObjectId) -> Result<&lopdf::Stream> {
    let (direct, inherited) = doc.get_page_resources(id)?;
    let resources = match direct {
        Some(dict) => dict,
        None => doc.get_dictionary(*inherited.first().context("Missing page resources")?)?,
    };
    let objects = resources
        .get_deref(b"XObject", doc)
        .context("No supported music font or scanned image on page")?
        .as_dict()?;
    let mut found = None;
    for (_, value) in objects.iter() {
        let stream = doc.dereference(value)?.1.as_stream()?;
        if stream.dict.get_deref(b"Subtype", doc)?.as_name()? != b"Image" {
            continue;
        }
        ensure!(
            found.is_none(),
            "Multiple images on one page. Expected one full-page image."
        );
        found = Some(stream);
    }
    found.context("No scanned image found on page")
}

pub fn jpeg(doc: &Document, id: ObjectId) -> Result<&[u8]> {
    let bytes = image(doc, id)?.content.as_slice();
    ensure!(
        bytes.starts_with(&[0xff, 0xd8]),
        "Audiveris integration requires a JPEG scan"
    );
    Ok(bytes)
}

pub fn inspect(doc: &Document, id: ObjectId, page: u32) -> Result<Layout> {
    let mut dict = doc.get_dictionary(id)?;
    let mut rotation = 0;
    for _ in 0..64 {
        if dict.has(b"Rotate") {
            rotation = dict.get_deref(b"Rotate", doc)?.as_i64()?.rem_euclid(360);
            break;
        }
        if !dict.has(b"Parent") {
            break;
        }
        dict = dict.get_deref(b"Parent", doc)?.as_dict()?;
    }
    ensure!(rotation % 90 == 0, "Invalid PDF rotation");
    let image = image(doc, id)?;
    let bytes = image.content.as_slice();
    let fax = if bytes.starts_with(&[0xff, 0xd8]) {
        None
    } else {
        Some(fax_image(doc, image, rotation)?)
    };
    let (pixels, width) = if let Some((data, w)) = &fax {
        downsample(data, *w, 1100)
    } else {
        decode(bytes, rotation, 1100)?
    };
    let mut result = layout(page, &pixels, width);
    result.rotation = rotation;
    if !result.staves.is_empty() {
        if let Some((data, w)) = fax {
            let (high, detail_width) = downsample(&data, w, 2200);
            crate::heads::detect(&mut result, &high, detail_width);
        } else if width >= 1100
            && let Ok((high, detail_width)) = decode(bytes, rotation, 2200)
        {
            crate::heads::detect(&mut result, &high, detail_width);
        } else if result.staves.iter().any(|r| r.gap < 8.) && pixels.len() < 8_000_000 {
            let mut enlarged = double_resolution(&pixels, width);
            // A low-resolution scan can have gray paper and faint stems.
            // Stretch its contrast before scoring the interpolated heads.
            let mut histogram = [0usize; 256];
            for &p in enlarged.iter().step_by(7) {
                histogram[p as usize] += 1;
            }
            let total = histogram.iter().sum::<usize>();
            let white = histogram
                .iter()
                .scan(0, |count, &n| {
                    *count += n;
                    Some(*count)
                })
                .position(|n| n * 2 >= total)
                .unwrap_or(255);
            if (150..235).contains(&white) {
                let black = white / 3;
                for p in &mut enlarged {
                    *p = (((*p as usize).saturating_sub(black) * 255 / (white - black)).min(255))
                        as u8;
                }
            }
            crate::heads::detect(&mut result, &enlarged, width * 2);
        } else {
            crate::heads::detect(&mut result, &pixels, width);
        }
    }
    Ok(result)
}

fn fax_image(doc: &Document, image: &lopdf::Stream, rotation: i64) -> Result<(Vec<u8>, usize)> {
    let dict = &image.dict;
    ensure!(
        dict.get_deref(b"Filter", doc)?.as_name()? == b"CCITTFaxDecode",
        "Expected JPEG or CCITT Group 4 scan"
    );
    let params = dict.get_deref(b"DecodeParms", doc)?.as_dict()?;
    let number = |key: &[u8]| dict.get_deref(key, doc)?.as_i64();
    let width = u32::try_from(number(b"Width")?)?;
    let height = u32::try_from(number(b"Height")?)?;
    ensure!(
        dict.get_deref(b"ColorSpace", doc)?.as_name()? == b"DeviceGray",
        "Expected a monochrome scan"
    );
    let inverted = if let Ok(value) = dict.get_deref(b"Decode", doc) {
        let values = value.as_array()?;
        ensure!(values.len() == 2, "Invalid monochrome decode array");
        let endpoints = (values[0].as_float()?, values[1].as_float()?);
        ensure!(
            matches!(endpoints, (0., 1.) | (1., 0.)),
            "Unsupported monochrome decode array"
        );
        endpoints == (1., 0.)
    } else {
        false
    };
    ensure!(
        width >= 16
            && height >= 16
            && width <= 20000
            && height <= 20000
            && u64::from(width) * u64::from(height) <= 100_000_000,
        "Unsupported scan dimensions"
    );
    ensure!(
        params.get_deref(b"K", doc)?.as_i64()? < 0
            && number(b"BitsPerComponent")? == 1
            && !params
                .get_deref(b"EncodedByteAlign", doc)
                .and_then(|a| a.as_bool())
                .unwrap_or(false)
            && params
                .get_deref(b"Columns", doc)
                .and_then(|a| a.as_i64())
                .unwrap_or(1728)
                == i64::from(width),
        "Unsupported CCITT parameters"
    );
    let mut pixels = Vec::with_capacity((width * height) as usize);
    fax::decoder::decode_g4(
        image.content.iter().copied(),
        width,
        Some(height),
        |transitions| {
            pixels.extend(fax::decoder::pels(transitions, width).map(|p| match p {
                fax::Color::Black => 0,
                fax::Color::White => 255,
            }));
        },
    )
    .context("Invalid CCITT Group 4 image")?;
    ensure!(
        pixels.len() == (width * height) as usize,
        "Incomplete CCITT image"
    );
    if inverted
        != params
            .get_deref(b"BlackIs1", doc)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        for p in &mut pixels {
            *p = 255 - *p;
        }
    }
    Ok(rotate(pixels, width as usize, rotation))
}

fn downsample(data: &[u8], width: usize, target: usize) -> (Vec<u8>, usize) {
    let factor = (width / target).max(1);
    let out_width = width / factor;
    let mut pixels = Vec::with_capacity(out_width * (data.len() / width / factor));
    for block in data.chunks_exact(width * factor) {
        for x in 0..out_width {
            let sum = block
                .chunks_exact(width)
                .map(|line| {
                    line[x * factor..(x + 1) * factor]
                        .iter()
                        .map(|&v| v as u32)
                        .sum::<u32>()
                })
                .sum::<u32>();
            pixels.push((sum / (factor * factor) as u32) as u8);
        }
    }
    (pixels, out_width)
}

fn double_resolution(data: &[u8], width: usize) -> Vec<u8> {
    let mut output = vec![0; data.len() * 4];
    for (y, row) in data.chunks_exact(width).enumerate() {
        let next = data.get((y + 1) * width..(y + 2) * width).unwrap_or(row);
        for x in 0..width {
            let r = (x + 1).min(width - 1);
            let (a, b, c, d) = (row[x] as u16, row[r] as u16, next[x] as u16, next[r] as u16);
            let k = y * width * 4 + 2 * x;
            output[k] = a as u8;
            output[k + 1] = ((a + b) / 2) as u8;
            output[k + 2 * width] = ((a + c) / 2) as u8;
            output[k + 2 * width + 1] = ((a + b + c + d) / 4) as u8;
        }
    }
    output
}

fn decode(bytes: &[u8], rotation: i64, target: u16) -> Result<(Vec<u8>, usize)> {
    let mut decoder = Decoder::new(bytes);
    decoder.set_max_decoding_buffer_size(128 * 1024 * 1024);
    // The decoder stops when either dimension reaches the requested size.
    let (width, height) = if rotation % 180 == 0 {
        decoder.scale(target, u16::MAX)?
    } else {
        decoder.scale(u16::MAX, target)?
    };
    let pixels = decoder.decode()?;
    let gray = match decoder.info().context("Missing JPEG header")?.pixel_format {
        PixelFormat::L8 => pixels,
        PixelFormat::RGB24 => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8)
            .collect(),
        _ => anyhow::bail!("Expected 8-bit grayscale or RGB JPEG"),
    };
    ensure!(
        width >= 16 && gray.len() == width as usize * height as usize,
        "Unsupported image size"
    );
    Ok(rotate(gray, width as usize, rotation))
}

fn rotate(mut pixels: Vec<u8>, width: usize, rotation: i64) -> (Vec<u8>, usize) {
    match rotation {
        0 => (pixels, width),
        180 => {
            pixels.reverse();
            (pixels, width)
        }
        _ => {
            let height = pixels.len() / width;
            let mut result = vec![0; pixels.len()];
            for (i, &p) in pixels.iter().enumerate() {
                let (x, y) = (i % width, i / width);
                let target = if rotation == 90 {
                    x * height + height - 1 - y
                } else {
                    (width - 1 - x) * height + y
                };
                result[target] = p;
            }
            (result, height)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fax_group_four_decodes_and_rotates() {
        use fax::{Color, VecWriter, encoder::Encoder};
        use lopdf::{Document, Stream, dictionary};
        let mut encoder = Encoder::new(VecWriter::new());
        for y in 0..20 {
            encoder
                .encode_line(
                    (0..32).map(|x| {
                        if y == 3 && (4..12).contains(&x) {
                            Color::Black
                        } else {
                            Color::White
                        }
                    }),
                    32,
                )
                .unwrap();
        }
        let bytes = encoder.finish().unwrap().finish();
        let mut doc = Document::new();
        let width = doc.add_object(32);
        let image = Stream::new(
            dictionary! {"Filter"=>"CCITTFaxDecode","Width"=>width,"Height"=>20,"BitsPerComponent"=>1,"ColorSpace"=>"DeviceGray","Decode"=>vec![1.into(),0.into()],
            "DecodeParms"=>dictionary!{"K"=>-1,"Columns"=>width,"Rows"=>20,"BlackIs1"=>true}},
            bytes,
        );
        let (pixels, w) = super::fax_image(&doc, &image, 90).unwrap();
        assert_eq!(w, 20);
        assert_eq!(pixels.iter().filter(|&&p| p == 0).count(), 8);
        assert_eq!(pixels[4 * w + 16], 0);
        assert_eq!(pixels[12 * w + 16], 255);
    }
    #[test]
    fn measure_rest_hangs_from_fourth_line() {
        let mut image = vec![255; 640 * 240];
        for mid in [60, 170] {
            for y in [mid - 32, mid - 16, mid, mid + 16, mid + 32] {
                image[y * 640 + 20..y * 640 + 620].fill(0);
            }
        }
        for y in 44..53 {
            image[y * 640 + 310..y * 640 + 330].fill(0);
        }
        for y in 162..171 {
            image[y * 640 + 310..y * 640 + 330].fill(0);
        }
        let preview: Vec<_> = image
            .as_chunks::<640>()
            .0
            .iter()
            .step_by(2)
            .flat_map(|r| r.iter().step_by(2).copied())
            .collect();
        let mut pg = super::layout(1, &preview, 320);
        crate::heads::detect(&mut pg, &image, 640);
        assert_eq!(pg.staves.len(), 2);
        assert_eq!(pg.staves[0].measure_rests.len(), 1);
        assert!((pg.staves[0].measure_rests[0] - 160.).abs() < 2.);
        assert!(pg.staves[1].measure_rests.is_empty());
    }
    #[test]
    fn alternative_piano_starts_in_second_bar() {
        let mut image = vec![255; 640 * 720];
        for (i, gap) in [8, 8, 8, 8, 6, 6, 8, 8].into_iter().enumerate() {
            for l in 0..5 {
                let at = (50 + 86 * i + (l * gap) - 2 * gap) * 640;
                image[at + 20..at + 620].fill(0);
            }
        }
        let mut pg = super::layout(1, &image, 640);
        pg.systems = vec![super::System {
            left_bar: None,
            first_staff: 1,
            last_staff: 8,
            bar_ends: vec![320, 620],
            signatures: vec![],
            meters: vec![],
            meter_positions: vec![],
            trailing_cancellation: false,
        }];
        assert!(pg.has_piano_ossia(&pg.systems[0]));
        for (staff, x, step) in [(6, 110., 0), (6, 420., 0), (4, 420., 1)] {
            let r = &mut pg.staves[staff];
            r.whole_heads.push(crate::heads::Head {
                diamond: false,
                whole_dot: false,
                x,
                y: r.mid,
                step,
                score: 1.,
                accidental: None,
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("score.native.musicxml");
        crate::native::run(&[pg], (4, 4), None, &out).unwrap();
        let main = std::fs::read_to_string(&out).unwrap();
        let alt = std::fs::read_to_string(out.with_extension("ossia.musicxml")).unwrap();
        assert_eq!(main.matches("<step>B</step>").count(), 2);
        assert_eq!(alt.matches("<step>B</step>").count(), 1);
        assert_eq!(alt.matches("<step>C</step>").count(), 1);
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(out.with_extension("json")).unwrap()).unwrap();
        assert_eq!(report["ossia_measures"], serde_json::json!([2]));
    }

    #[test]
    fn reduced_pair_above_main_piano() {
        let mut image = vec![255; 320 * 460];
        for (mid, gap) in [(40, 8), (100, 8), (160, 6), (220, 6), (280, 8), (350, 8)] {
            for i in 0..5 {
                let start = (mid + (i - 2) * gap) as usize * 320;
                image[start..start + 320].fill(0);
            }
        }
        let data = super::layout(1, &image, 320);
        assert_eq!(data.staves.len(), 6);
        assert_eq!(data.pairs[0].ossia_candidate, [3, 4]);
    }
}
