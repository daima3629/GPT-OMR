//! Extract the positioned glyphs and paths of Quartz-style music PDFs.
use anyhow::{Result, ensure};
use lopdf::{Document, Object, ObjectId, content::Content};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub code: char,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub x: f64,
    pub top: f64,
    pub end: f64,
    pub bottom: f64,
}
impl Line {
    pub fn vertical(self) -> bool {
        self.end - self.x < 0.03
    }
}
pub type Point = (f64, f64);
#[derive(Default)]
pub struct Page {
    pub glyphs: Vec<Glyph>,
    pub lines: Vec<Line>,
    pub curves: Vec<Vec<Point>>,
}

#[derive(Clone, Copy)]
struct Matrix([f64; 6]);
impl Matrix {
    fn point(self, x: f64, y: f64) -> Point {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }
    fn concat(self, m: [f64; 6]) -> Self {
        let [a, b, c, d, _, _] = self.0;
        let [u, v, w, z, x, y] = m;
        let (e, f) = self.point(x, y);
        Self([
            a * u + c * v,
            b * u + d * v,
            a * w + c * z,
            b * w + d * z,
            e,
            f,
        ])
    }
}

fn numbers<const N: usize>(args: &[Object]) -> Result<[f64; N]> {
    ensure!(args.len() == N, "Invalid PDF operator arity");
    let mut values = [0.; N];
    for (n, arg) in values.iter_mut().zip(args) {
        *n = arg.as_float()? as f64;
        ensure!(n.is_finite(), "Non-finite PDF coordinate");
    }
    Ok(values)
}

impl Page {
    fn paint(&mut self, path: &mut Vec<Point>, fill: bool) {
        if let &[(x, y), (u, v)] = path.as_slice() {
            self.lines.push(Line {
                x: x.min(u),
                end: x.max(u),
                top: y.min(v),
                bottom: y.max(v),
            });
        } else if fill || path.len() == 3 {
            self.curves.push(std::mem::take(path));
        }
        path.clear();
    }
}

pub fn extract(doc: &Document, id: ObjectId) -> Result<Option<Page>> {
    let mut fonts = BTreeMap::new();
    for (key, font) in doc.get_page_fonts(id)? {
        if font
            .get(b"BaseFont")
            .and_then(Object::as_name)
            .is_ok_and(|n| n.ends_with(b"Chaconne"))
        {
            fonts.insert(key, font.get_font_encoding(doc)?);
        }
    }
    if fonts.is_empty() {
        return Ok(None);
    }
    let mut page = Page::default();
    let mut path = Vec::new();
    let mut stack = Vec::new();
    // Use PDF points with downward-positive y. Only relative distances matter.
    let mut transform = Matrix([1., 0., 0., -1., 0., 0.]);
    let mut font = None;
    let mut origin = None;
    for op in Content::decode(&doc.get_page_content(id)?)?.operations {
        let args = &op.operands;
        match op.operator.as_str() {
            "q" => stack.push((transform, font)),
            "Q" => {
                if let Some(state) = stack.pop() {
                    (transform, font) = state
                }
            }
            "cm" => transform = transform.concat(numbers(args)?),
            "m" | "l" => {
                if op.operator == "m" {
                    path.clear()
                }
                let [x, y] = numbers(args)?;
                path.push(transform.point(x, y));
            }
            "c" => {
                let [_, _, _, _, x, y] = numbers(args)?;
                path.push(transform.point(x, y));
            }
            "h" => {
                if let Some(&first) = path.first() {
                    path.push(first)
                }
            }
            "S" | "f" | "f*" => page.paint(&mut path, op.operator != "S"),
            "n" => path.clear(),
            "BT" => origin = None,
            "Tm" => {
                let [_, _, _, _, x, y] = numbers(args)?;
                origin = Some(transform.point(x, y));
            }
            "Tf" => {
                font = args
                    .first()
                    .and_then(|n| n.as_name().ok())
                    .and_then(|key| fonts.get(key))
            }
            "Tj" | "TJ" => {
                if let (Some(enc), Some((x, y)), Some(obj)) = (font, origin, args.first()) {
                    let chunks = match obj {
                        Object::Array(a) => a.as_slice(),
                        _ => args.as_slice(),
                    };
                    for bytes in chunks.iter().filter_map(|v| v.as_str().ok()) {
                        let text = Document::decode_text(enc, bytes)?;
                        if let Some(code) = text.chars().next() {
                            page.glyphs.push(Glyph { code, x, y });
                        }
                    }
                }
            }
            _ => {}
        }
    }
    page.glyphs.sort_by(|a, b| a.x.total_cmp(&b.x));
    Ok(Some(page))
}
