//! Compose the status dot inside the existing 48px mark, then sample it at
//! the size the shell needs. Alpha is straight until the platform conversion.
use super::Mark;
use std::{io::Cursor, sync::OnceLock};

fn mark(dark: bool) -> &'static [u8] {
    static LIGHT: OnceLock<Vec<u8>> = OnceLock::new();
    static DARK: OnceLock<Vec<u8>> = OnceLock::new();
    let (cache, bytes): (_, &[u8]) = if dark {
        (
            &DARK,
            include_bytes!("../../../../gpui/assets/marks/kuvo-dark.png"),
        )
    } else {
        (
            &LIGHT,
            include_bytes!("../../../../gpui/assets/marks/kuvo-light.png"),
        )
    };
    cache.get_or_init(|| {
        let mut pixels = vec![0; 48 * 48 * 4];
        if let Ok(mut reader) = png::Decoder::new(Cursor::new(bytes)).read_info() {
            let _ = reader.next_frame(&mut pixels);
        }
        pixels
    })
}

pub fn rgba(state: Mark, dark: bool, size: usize) -> Vec<u8> {
    let base = mark(dark);
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let mut sums = [0u32; 4];
            for dy in 0..3 {
                for dx in 0..3 {
                    let sx = ((x * 3 + dx) * 2 + 1) * 8 / size;
                    let sy = ((y * 3 + dy) * 2 + 1) * 8 / size;
                    let i = (sy * 48 + sx) * 4;
                    let mut pixel = [base[i], base[i + 1], base[i + 2], base[i + 3]];
                    if state == Mark::Offline {
                        pixel[3] /= 2;
                    }
                    if state != Mark::Idle {
                        let cy = if state == Mark::Waiting { 10 } else { 37 };
                        let d = sx.abs_diff(37).pow(2) + sy.abs_diff(cy).pow(2);
                        if d <= 121 {
                            pixel = match (state, dark) {
                                _ if d > 81 => [0; 4],
                                (Mark::Waiting, true) => [227, 163, 64, 255],
                                (Mark::Waiting, false) => [184, 119, 7, 255],
                                (Mark::Working, true) => [73, 168, 119, 255],
                                (Mark::Working, false) => [33, 137, 82, 255],
                                _ if d < 36 => [0; 4],
                                _ => [135, 135, 140, 255],
                            };
                        }
                    }
                    for k in 0..3 {
                        sums[k] += pixel[k] as u32 * pixel[3] as u32;
                    }
                    sums[3] += pixel[3] as u32;
                }
            }
            for k in 0..3 {
                out.push((sums[k] / sums[3].max(1)) as u8);
            }
            out.push((sums[3] / 9) as u8);
        }
    }
    out
}
