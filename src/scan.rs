//! Staff layout for scanned pages with one full-page JPEG.
use anyhow::{Context, Result, ensure};
use jpeg_decoder::{Decoder, PixelFormat};
use lopdf::{Document, ObjectId};
use serde::Serialize;

#[derive(Serialize)]
pub struct Layout {
    pub page: u32,
    width: usize,
    height: usize,
    staves: Vec<Row>,
    pairs: Vec<Pair>,
}
#[derive(Serialize)]
struct Row {
    mid: f64,
    gap: f64,
    strips: Vec<usize>,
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
        staves.push(Row { mid, gap, strips });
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
        width,
        height: image.len() / width,
        staves,
        pairs,
    }
}

pub fn inspect(doc: &Document, id: ObjectId, page: u32) -> Result<Layout> {
    let images = doc
        .get_page_images(id)
        .context("Expected a Chaconne score or a single scanned JPEG")?;
    ensure!(images.len() == 1, "Expected one JPEG per scanned page");
    let mut decoder = Decoder::new(images[0].content);
    decoder.set_max_decoding_buffer_size(128 * 1024 * 1024);
    // The decoder stops when either dimension reaches the requested size.
    let (width, height) = decoder.scale(1100, u16::MAX)?;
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
    Ok(layout(page, &gray, width as usize))
}

#[cfg(test)]
mod tests {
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
