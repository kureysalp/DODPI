//! The app icon: an arrow passing through a gap in a wall. Drawn in code so the
//! window and, through the build script, the executable share one source.

/// Square RGBA image, top row first, straight alpha.
pub fn rgba(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 8;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut plate, mut mark) = (0, 0);
            for sample in 0..SAMPLES * SAMPLES {
                let at = |pixel: u32, sub: u32| {
                    (pixel as f32 + (sub as f32 + 0.5) / SAMPLES as f32) / size as f32
                };
                let (u, v) = (at(x, sample % SAMPLES), at(y, sample / SAMPLES));
                if rounded_rect(u, v, [0.03, 0.03, 0.97, 0.97], 0.21) {
                    plate += 1;
                    mark += u32::from(is_mark(u, v));
                }
            }
            let blend = |plate_color: u32, mark_color: u32| {
                ((plate_color * (plate - mark) + mark_color * mark) / plate.max(1)) as u8
            };
            pixels.extend([
                blend(0x0F, 0xFF),
                blend(0x76, 0xFF),
                blend(0x6E, 0xFF),
                (plate * 255 / (SAMPLES * SAMPLES)) as u8,
            ]);
        }
    }
    pixels
}

fn is_mark(u: f32, v: f32) -> bool {
    let wall = (0.40..=0.525).contains(&u) && !(0.3125..=0.6875).contains(&v);
    let inside = (0.125..=0.875).contains(&v);
    let shaft = (0.1875..=0.70).contains(&u) && (v - 0.5).abs() <= 0.0625;
    // The head narrows from its base at 0.625 to its tip at 0.84.
    let head = (0.625..=0.84).contains(&u) && (v - 0.5).abs() <= (0.84 - u) * 0.85;
    (wall && inside) || shaft || head
}

fn rounded_rect(u: f32, v: f32, [left, top, right, bottom]: [f32; 4], radius: f32) -> bool {
    let dx = (left + radius - u).max(u - right + radius).max(0.0);
    let dy = (top + radius - v).max(v - bottom + radius).max(0.0);
    dx * dx + dy * dy <= radius * radius
}
