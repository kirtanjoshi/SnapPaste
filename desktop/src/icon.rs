//! Shared procedural SnapPaste app icon generator (blue-indigo rounded square + golden lightning bolt).
//! Used at runtime for the window title bar, taskbar, and system tray, and at build time for the `.exe` icon.

/// Generates an anti-aliased RGBA8888 bitmap (`size * size * 4` bytes) of the SnapPaste logo.
pub fn generate_rgba(size: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let samples: u32 = 4;
    let total_samples = (samples * samples) as f32;
    let inv_size = 1.0 / size as f32;

    // Rounded square bounds in normalized [0, 1] space
    let pad = 0.04_f32;
    let half = 0.5_f32 - pad;
    let radius = 0.22_f32;

    // Lightning bolt polygon in normalized [0, 1] space
    const BOLT: [(f32, f32); 6] = [
        (0.57, 0.15),
        (0.26, 0.54),
        (0.49, 0.54),
        (0.43, 0.85),
        (0.74, 0.45),
        (0.51, 0.45),
    ];

    for y in 0..size {
        for x in 0..size {
            let mut r_acc = 0.0_f32;
            let mut g_acc = 0.0_f32;
            let mut b_acc = 0.0_f32;
            let mut a_acc = 0.0_f32;

            for sy in 0..samples {
                let v = (y as f32 + (sy as f32 + 0.5) / samples as f32) * inv_size;
                for sx in 0..samples {
                    let u = (x as f32 + (sx as f32 + 0.5) / samples as f32) * inv_size;

                    // Signed distance to rounded rectangle centered at (0.5, 0.5)
                    let dx = (u - 0.5).abs() - (half - radius);
                    let dy = (v - 0.5).abs() - (half - radius);
                    let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt()
                        + dx.max(dy).min(0.0)
                        - radius;

                    if dist <= 0.0 {
                        let (r, g, b) = if point_in_polygon(u, v, &BOLT) {
                            // Golden-amber to vibrant orange vertical gradient (#fde047 -> #f97316)
                            let t = ((v - 0.15) / 0.70).clamp(0.0, 1.0);
                            (
                                lerp(253.0, 249.0, t),
                                lerp(224.0, 115.0, t),
                                lerp(71.0, 22.0, t),
                            )
                        } else {
                            // Blue to indigo diagonal gradient (#3b82f6 -> #6366f1)
                            let t = ((u + v) * 0.5).clamp(0.0, 1.0);
                            (
                                lerp(59.0, 99.0, t),
                                lerp(130.0, 102.0, t),
                                lerp(246.0, 241.0, t),
                            )
                        };
                        r_acc += r;
                        g_acc += g;
                        b_acc += b;
                        a_acc += 1.0;
                    }
                }
            }

            let idx = ((y * size + x) * 4) as usize;
            if a_acc > 0.0 {
                rgba[idx] = (r_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (g_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (b_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = ((a_acc / total_samples) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    rgba
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Ray-casting point-in-polygon test.
#[inline]
fn point_in_polygon(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        let intersects = ((yi > py) != (yj > py))
            && (px < (xj - xi) * (py - yi) / (yj - yi) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}
