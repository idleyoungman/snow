//! What a region of the screen looks like, exactly: the colors in it and,
//! for a small region, which pixel has which, so a drawing can be checked
//! without an image.

use anyhow::{Result, bail};
use std::collections::HashMap;

/// The most pixels a region may have to be drawn out as a grid
const MAX_GRID_PIXELS: usize = 4096;
/// The most colors to list
const MAX_COLORS: usize = 32;
/// The marks for the colors beyond black and white, most common first
const MARKS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// A region as `[left, top, right, bottom]`, right and bottom not included
pub type Region = [i64; 4];

/// Describes `region` of a screen of RGBA pixels: its size, each color with
/// its count (most common first), and for a small region the rows of marks.
/// Black is `#` and white `.`; the others are letters, named in the list.
pub fn describe(width: usize, height: usize, rgba: &[u8], region: Region) -> Result<String> {
    let [left, top, right, bottom] = region;
    if left < 0 || top < 0 || right <= left || bottom <= top {
        bail!("rect is [left, top, right, bottom] with right > left and bottom > top, from 0");
    }
    if right as usize > width || bottom as usize > height {
        bail!("rect {region:?} is not inside the {width}x{height} screen");
    }
    let (left, top, right, bottom) = (left as usize, top as usize, right as usize, bottom as usize);
    let pixel = |x: usize, y: usize| -> u32 {
        let i = (y * width + x) * 4;
        u32::from_be_bytes([0, rgba[i], rgba[i + 1], rgba[i + 2]])
    };

    let mut counts: HashMap<u32, usize> = HashMap::new();
    for y in top..bottom {
        for x in left..right {
            *counts.entry(pixel(x, y)).or_default() += 1;
        }
    }
    // Most common first; equal counts by color, so the output is stable
    let mut colors: Vec<(u32, usize)> = counts.into_iter().collect();
    colors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    let mut marks: HashMap<u32, char> = HashMap::new();
    let mut letters = MARKS.iter();
    for &(color, _) in &colors {
        let mark = match color {
            0x000000 => '#',
            0xFFFFFF => '.',
            _ => letters.next().map_or('?', |&b| b as char),
        };
        marks.insert(color, mark);
    }

    let (w, h) = (right - left, bottom - top);
    let mut out = format!(
        "[{left},{top},{right},{bottom}] {w}x{h}, {} colors:",
        colors.len()
    );
    for &(color, n) in colors.iter().take(MAX_COLORS) {
        out += &format!(" {} #{color:06X} x{n};", marks[&color]);
    }
    if colors.len() > MAX_COLORS {
        out += &format!(" and {} more", colors.len() - MAX_COLORS);
    }
    if w * h <= MAX_GRID_PIXELS {
        for y in top..bottom {
            out.push('\n');
            out.extend((left..right).map(|x| marks[&pixel(x, y)]));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4x3 screen: black on the left two columns, white elsewhere, one red pixel
    fn screen() -> Vec<u8> {
        let mut rgba = vec![];
        for y in 0..3 {
            for x in 0..4 {
                let c: [u8; 3] = match (x, y) {
                    (3, 2) => [255, 0, 0],
                    (0 | 1, _) => [0, 0, 0],
                    _ => [255, 255, 255],
                };
                rgba.extend([c[0], c[1], c[2], 255]);
            }
        }
        rgba
    }

    #[test]
    fn draws_a_small_region_as_marks() {
        let text = describe(4, 3, &screen(), [0, 0, 4, 3]).unwrap();
        assert_eq!(
            text,
            "[0,0,4,3] 4x3, 3 colors: # #000000 x6; . #FFFFFF x5; a #FF0000 x1;\n##..\n##..\n##.a"
        );
    }

    #[test]
    fn a_sub_region_counts_only_itself() {
        let text = describe(4, 3, &screen(), [1, 0, 3, 1]).unwrap();
        assert_eq!(
            text,
            "[1,0,3,1] 2x1, 2 colors: # #000000 x1; . #FFFFFF x1;\n#."
        );
    }

    #[test]
    fn a_big_region_is_only_counted() {
        let rgba = vec![255; 128 * 64 * 4 * 2];
        let text = describe(128, 128, &rgba, [0, 0, 128, 128]).unwrap();
        assert_eq!(text, "[0,0,128,128] 128x128, 1 colors: . #FFFFFF x16384;");
    }

    #[test]
    fn a_region_off_the_screen_is_refused() {
        assert!(describe(4, 3, &screen(), [0, 0, 5, 3]).is_err());
        assert!(describe(4, 3, &screen(), [2, 0, 2, 3]).is_err());
        assert!(describe(4, 3, &screen(), [-1, 0, 2, 3]).is_err());
    }
}
