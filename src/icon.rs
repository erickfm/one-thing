//! Draws the tray icon with smooth edges: a green disc with a white "1" when
//! all is well, a red disc with a white "!" when something needs attention.

pub const SIZE: usize = 32;
/// Each pixel is sampled this many times across and down to smooth edges.
const SAMPLES: usize = 4;

fn in_disc(x: f32, y: f32) -> bool {
    let (dx, dy) = (x - 16.0, y - 16.0);
    dx * dx + dy * dy <= 15.5 * 15.5
}

fn in_one(x: f32, y: f32) -> bool {
    let stem = (15.0..=18.5).contains(&x) && (7.5..=24.0).contains(&y);
    // The flag: a short stroke running down and left from the top of the stem.
    let along = 15.0 - x;
    let flag = (0.0..=4.5).contains(&along) && (y - (7.5 + along * 0.9)).abs() <= 1.7 && y >= 7.5;
    let foot = (11.5..=22.0).contains(&x) && (21.5..=24.0).contains(&y);
    stem || flag || foot
}

fn in_bang(x: f32, y: f32) -> bool {
    let stem = (14.2..=17.8).contains(&x) && (7.0..=18.5).contains(&y);
    let (dx, dy) = (x - 16.0, y - 22.6);
    stem || dx * dx + dy * dy <= 2.1 * 2.1
}

/// The icon as RGBA bytes, green when all is well and red otherwise.
pub fn rgba(ok: bool) -> Vec<u8> {
    let background: [f32; 3] = if ok { [34.0, 176.0, 90.0] } else { [214.0, 69.0, 61.0] };
    let mut out = vec![0u8; SIZE * SIZE * 4];
    let total = (SAMPLES * SAMPLES) as f32;
    for py in 0..SIZE {
        for px in 0..SIZE {
            let (mut disc, mut one) = (0.0f32, 0.0f32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = px as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    if in_disc(x, y) {
                        disc += 1.0;
                        if (ok && in_one(x, y)) || (!ok && in_bang(x, y)) {
                            one += 1.0;
                        }
                    }
                }
            }
            if disc == 0.0 {
                continue;
            }
            let white = one / disc;
            let i = (py * SIZE + px) * 4;
            for c in 0..3 {
                out[i + c] = (background[c] * (1.0 - white) + 255.0 * white).round() as u8;
            }
            out[i + 3] = (255.0 * disc / total).round() as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_a_disc_with_a_white_one() {
        let pixels = rgba(true);
        assert_eq!(pixels.len(), SIZE * SIZE * 4);
        let at = |x: usize, y: usize| &pixels[(y * SIZE + x) * 4..(y * SIZE + x) * 4 + 4];
        assert_eq!(at(0, 0)[3], 0, "corners are transparent");
        assert_eq!(at(16, 16), &[255, 255, 255, 255], "the stem is white");
        assert_eq!(at(6, 16), &[34, 176, 90, 255], "the disc is green");
        let bad = rgba(false);
        assert_eq!(&bad[(16 * SIZE + 6) * 4..][..3], &[214, 69, 61], "or red");
        assert_eq!(&bad[(12 * SIZE + 16) * 4..][..3], &[255, 255, 255], "with a white !");
        assert_eq!(&bad[(19 * SIZE + 16) * 4..][..3], &[214, 69, 61], "gap above the dot");
        let edge = at(1, 10)[3];
        assert!(edge > 0 && edge < 255, "edges are partly transparent, got {edge}");
    }

    /// `ICON_PREVIEW=/some/dir cargo test icon_preview` writes the icons as
    /// .ppm files (over a grey and a white background) for a look.
    #[test]
    fn icon_preview() {
        let Ok(dir) = std::env::var("ICON_PREVIEW") else { return };
        for (name, ok) in [("ok", true), ("bad", false)] {
            let pixels = rgba(ok);
            for (bg_name, bg) in [("dark", 40.0f32), ("light", 240.0)] {
                let mut ppm = format!("P6\n{SIZE} {SIZE}\n255\n").into_bytes();
                for p in pixels.chunks_exact(4) {
                    let a = p[3] as f32 / 255.0;
                    for c in 0..3 {
                        ppm.push((p[c] as f32 * a + bg * (1.0 - a)).round() as u8);
                    }
                }
                std::fs::write(format!("{dir}/icon-{name}-{bg_name}.ppm"), ppm).unwrap();
            }
        }
    }
}
