//! Squarified treemap layout (Bruls, Huizing & van Wijk).

use eframe::egui::{Rect, pos2};

fn worst(row: &[f64], side: f64) -> f64 {
    let sum: f64 = row.iter().sum();
    let (mut mx, mut mn) = (f64::MIN, f64::MAX);
    for &r in row {
        mx = mx.max(r);
        mn = mn.min(r);
    }
    let s2 = sum * sum;
    let w2 = side * side;
    (w2 * mx / s2).max(s2 / (w2 * mn))
}

/// Lay out `sizes` (sorted descending, all > 0) inside `rect`. Returns one rect per size.
pub fn squarify(sizes: &[f64], rect: Rect) -> Vec<Rect> {
    let total: f64 = sizes.iter().sum();
    let mut out = Vec::with_capacity(sizes.len());
    if total <= 0.0 || rect.width() < 1.0 || rect.height() < 1.0 {
        return out;
    }
    let scale = (rect.width() as f64 * rect.height() as f64) / total;
    let areas: Vec<f64> = sizes.iter().map(|s| s * scale).collect();

    let (mut x, mut y) = (rect.left() as f64, rect.top() as f64);
    let (mut w, mut h) = (rect.width() as f64, rect.height() as f64);
    let mut i = 0;
    while i < areas.len() {
        let side = w.min(h);
        let mut j = i + 1;
        while j < areas.len() && worst(&areas[i..=j], side) <= worst(&areas[i..j], side) {
            j += 1;
        }
        let row = &areas[i..j];
        let sum: f64 = row.iter().sum();
        if w >= h {
            // column on the left
            let cw = if h > 0.0 { sum / h } else { 0.0 };
            let mut yy = y;
            for a in row {
                let rh = if cw > 0.0 { a / cw } else { 0.0 };
                out.push(Rect::from_min_max(pos2(x as f32, yy as f32), pos2((x + cw) as f32, (yy + rh) as f32)));
                yy += rh;
            }
            x += cw;
            w -= cw;
        } else {
            // row along the top
            let rh = if w > 0.0 { sum / w } else { 0.0 };
            let mut xx = x;
            for a in row {
                let cw = if rh > 0.0 { a / rh } else { 0.0 };
                out.push(Rect::from_min_max(pos2(xx as f32, y as f32), pos2((xx + cw) as f32, (y + rh) as f32)));
                xx += cw;
            }
            y += rh;
            h -= rh;
        }
        i = j;
    }
    out
}
