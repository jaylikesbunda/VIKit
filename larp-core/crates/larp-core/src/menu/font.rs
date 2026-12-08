//! A small original bitmap font, baked into one atlas row.
//!
//! The glyphs are drawn here, not copied from any font file, so the atlas has
//! no third-party licence. Lowercase letters use the capital shapes; the menu
//! is short and upper-case reads well at small sizes.

/// Glyph box and the cell that holds it with a one-pixel margin.
pub const GLYPH_W: u32 = 5;
pub const GLYPH_H: u32 = 7;
pub const CELL_W: u32 = 8;
pub const CELL_H: u32 = 8;

/// First and last character in the atlas (inclusive).
pub const FIRST: u8 = 32;
pub const LAST: u8 = 126;

/// Atlas height in pixels: one row of cells.
pub const ATLAS_H: u32 = CELL_H;
/// Atlas width in pixels for every printable ASCII character.
pub const ATLAS_W: u32 = (LAST as u32 - FIRST as u32 + 1) * CELL_W;

/// Seven rows of five dots, the leftmost the highest bit.
#[rustfmt::skip]
pub const fn glyph(c: u8) -> [u8; 7] {
    let c = if c >= b'a' && c <= b'z' { c - 32 } else { c };
    match c {
        b' ' => [0; 7],
        b'!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        b'"' => [0b01010, 0b01010, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        b'#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000],
        b'$' => [0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100],
        b'%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        b'&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        b'\'' => [0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        b'(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        b')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        b'*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
        b'+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        b',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00110, 0b00100, 0b01000],
        b'-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        b'.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00110, 0b00110],
        b'/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        b'3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00010, 0b00100, 0b00100, 0b00100],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        b':' => [0b00000, 0b00110, 0b00110, 0b00000, 0b00110, 0b00110, 0b00000],
        b';' => [0b00000, 0b00110, 0b00110, 0b00000, 0b00110, 0b00100, 0b01000],
        b'<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        b'=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        b'>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        b'?' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
        b'@' => [0b01110, 0b10001, 0b10111, 0b10101, 0b10111, 0b10000, 0b01110],
        b'A' => [0b00100, 0b01010, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b01111],
        b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01111, 0b10000, 0b10000, 0b10011, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b11001, 0b11001, 0b10101, 0b10011, 0b10011, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        b'[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        b'\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        b']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        b'^' => [0b00100, 0b01010, 0b10001, 0b00000, 0b00000, 0b00000, 0b00000],
        b'_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        b'`' => [0b01000, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        b'{' => [0b00110, 0b01000, 0b01000, 0b10000, 0b01000, 0b01000, 0b00110],
        b'|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'}' => [0b01100, 0b00010, 0b00010, 0b00001, 0b00010, 0b00010, 0b01100],
        b'~' => [0b00000, 0b00000, 0b01001, 0b10110, 0b00000, 0b00000, 0b00000],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

/// The atlas as one row of eight-pixel cells, one byte a pixel: 255 lit.
pub fn atlas() -> Vec<u8> {
    let mut out = vec![0u8; (ATLAS_W * ATLAS_H) as usize];
    for c in FIRST..=LAST {
        let cell = u32::from(c - FIRST);
        let rows = glyph(c);
        for (y, bits) in rows.iter().enumerate() {
            for x in 0..GLYPH_W {
                if (bits >> (GLYPH_W - 1 - x)) & 1 != 0 {
                    let px = cell * CELL_W + x;
                    let py = y as u32;
                    out[(py * ATLAS_W + px) as usize] = 255;
                }
            }
        }
    }
    out
}

/// Texture coordinates of `c`, in the atlas's 0..1 space.
pub fn uv(c: u8) -> [f32; 4] {
    let c = if (FIRST..=LAST).contains(&c) { c } else { b'?' };
    let cell = u32::from(c - FIRST);
    let x0 = cell * CELL_W;
    let x1 = x0 + GLYPH_W;
    let inv_w = 1.0 / ATLAS_W as f32;
    let inv_h = 1.0 / ATLAS_H as f32;
    [
        x0 as f32 * inv_w,
        0.0,
        x1 as f32 * inv_w,
        GLYPH_H as f32 * inv_h,
    ]
}

/// Width in pixels of `text` at `scale`, including one empty column between
/// characters.
pub fn text_width(text: &str, scale: u32) -> u32 {
    let count = text.chars().count() as u32;
    if count == 0 {
        0
    } else {
        (count * (GLYPH_W + 1) - 1) * scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_printable_character_has_a_separate_cell() {
        for c in FIRST..=LAST {
            let a = glyph(c);
            assert!(a.iter().all(|row| row >> GLYPH_W == 0), "{c}");
            if c != b' ' {
                assert!(a.iter().any(|row| *row != 0), "{c} is blank");
            }
        }
        assert_ne!(glyph(b'A'), glyph(b'B'));
    }

    #[test]
    fn atlas_lights_the_first_glyph_cell_only() {
        let a = atlas();
        assert_eq!(a.len(), (ATLAS_W * ATLAS_H) as usize);
        // "A" starts at cell 33.
        let x = 33 * CELL_W;
        assert_eq!(a[x as usize], 0);
        assert_eq!(a[(x + 2) as usize], 255);
        // Space is empty.
        assert!(a[..CELL_W as usize].iter().all(|v| *v == 0));
    }

    #[test]
    fn uv_maps_inside_the_atlas() {
        let [u0, v0, u1, v1] = uv(b'A');
        assert!(u0 > 0.0 && u0 < 1.0);
        assert_eq!((v0, v1), (0.0, GLYPH_H as f32 / ATLAS_H as f32));
        assert!(u1 > u0);
    }

    #[test]
    fn width_counts_the_gaps() {
        assert_eq!(text_width("", 2), 0);
        assert_eq!(text_width("AB", 1), 11);
        assert_eq!(text_width("AB", 3), 33);
    }
}
