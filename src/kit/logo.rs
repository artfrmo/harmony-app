//! Procedural renderer for the Harmony mark (pulled from harmony.aseel.page/brand/mark.svg).
//!
//! The SVG is three shapes on a 512x512 canvas:
//!   * a white circle at (316,256) r=132 with a 16px #2553eb stroke (outer radius 140)
//!   * a #3b6ef6 circle at (196,256) r=140
//!   * the lens where both 140px discs overlap, filled #1e318a
//!
//! Shared by the app (window icon + in-app logo) and build.rs (the .exe icon).

const BLUE: [f32; 3] = [59.0, 110.0, 246.0];
const STROKE: [f32; 3] = [37.0, 83.0, 235.0];
const DEEP: [f32; 3] = [30.0, 49.0, 138.0];
const WHITE: [f32; 3] = [255.0, 255.0, 255.0];

fn sample(x: f32, y: f32) -> Option<[f32; 3]> {
    let da = ((x - 196.0).powi(2) + (y - 256.0).powi(2)).sqrt();
    let db = ((x - 316.0).powi(2) + (y - 256.0).powi(2)).sqrt();
    let in_a = da <= 140.0;
    let in_b = db <= 140.0;
    if in_a && in_b {
        Some(DEEP)
    } else if in_a {
        Some(BLUE)
    } else if in_b {
        Some(if db <= 124.0 { WHITE } else { STROKE })
    } else {
        None
    }
}

/// Render the mark as straight (unpremultiplied) RGBA8, `size` x `size`, 4x4 supersampled.
pub fn render_rgba(size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    // Crop the canvas slightly so the mark fills the icon: content spans x 56..456.
    let (x0, span) = (40.0_f32, 432.0_f32);
    let y0 = 256.0 - span / 2.0;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 3];
            let mut hits = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (px as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let v = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    if let Some(c) = sample(x0 + u * span, y0 + v * span) {
                        acc[0] += c[0];
                        acc[1] += c[1];
                        acc[2] += c[2];
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let h = hits as f32;
                out.push((acc[0] / h) as u8);
                out.push((acc[1] / h) as u8);
                out.push((acc[2] / h) as u8);
                out.push(((hits * 255) / (SS * SS)) as u8);
            }
        }
    }
    out
}
