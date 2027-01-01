//! Repeated downward-stem crosses on a single staff position.
use crate::{heads::Cross, recognition::Event, scan::Row};

pub fn read(row: &Row, left: f64, right: f64, center: i32) -> Option<Vec<Event>> {
    let inside = |x: f64| x > left + row.gap && x < right - row.gap;
    let crosses: Vec<_> = row
        .crosses
        .iter()
        .copied()
        .filter(|c| inside(c.x))
        .collect();
    if row.stemmed.iter().any(|s| inside(s.head.x)) || row.whole_heads.iter().any(|h| inside(h.x)) {
        return None;
    }
    let rests: Vec<_> = row
        .rests
        .iter()
        .filter(|r| inside(r.x) && r.duration == 4 && !r.dotted)
        .map(|r| r.x)
        .collect();
    decode(&crosses, &rests, row.gap, center)
}

fn decode(crosses: &[Cross], rests: &[f64], gap: f64, center: i32) -> Option<Vec<Event>> {
    let last = crosses.last()?;
    if crosses.len() < 4
        || crosses.len() > 12
        || !(last.circle || last.dot)
        || crosses[..crosses.len() - 1]
            .iter()
            .any(|c| c.step != last.step || c.circle || c.dot)
    {
        return None;
    }
    let mut positions: Vec<_> = crosses.iter().map(|c| (c.x, Some(c))).collect();
    positions.extend(rests.iter().map(|&x| (x, None)));
    positions.sort_by(|a, b| a.0.total_cmp(&b.0));
    positions.last()?.1?;
    let mut spaces: Vec<_> = positions.windows(2).map(|w| w[1].0 - w[0].0).collect();
    spaces.sort_by(f64::total_cmp);
    let unit = spaces[(spaces.len() - 1) / 2];
    if unit < 1.8 * gap {
        return None;
    }
    let mut cursor = 0;
    let mut events = vec![];
    for (i, &(x, c)) in positions.iter().enumerate() {
        let duration = if let Some(next) = positions.get(i + 1) {
            let d = (next.0 - x) / unit;
            if (0.78..1.24).contains(&d) {
                4
            } else if (1.7..2.3).contains(&d) && c.is_some() {
                8
            } else {
                return None;
            }
        } else if last.circle {
            24
        } else {
            12
        };
        events.push(Event {
            x,
            pitch: c.map(|v| center + v.step),
            start: cursor,
            duration,
            dotted: i + 1 == positions.len(),
            voice: 1,
            symbol: match c {
                None => ' ',
                Some(v) if v.circle => '⊗',
                _ => '¿',
            },
            ..Default::default()
        });
        cursor += duration;
    }
    (cursor == 48).then_some(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_regular_spacing_and_complete_meter() {
        let mut xs: Vec<_> = (0..10)
            .map(|n| Cross {
                x: 32. * n as f64,
                step: 2,
                dot: n == 9,
                circle: false,
            })
            .collect();
        assert_eq!(decode(&xs, &[], 10., 32).unwrap()[9].duration, 12);
        xs.remove(3);
        assert!(decode(&xs, &[96.], 10., 32).unwrap()[3].pitch.is_none());
        xs[0].step = 3;
        assert!(decode(&xs, &[], 10., 32).is_none());
        xs[0].step = 2;
        assert!(decode(&xs[1..], &[], 10., 32).is_none());
    }
}
