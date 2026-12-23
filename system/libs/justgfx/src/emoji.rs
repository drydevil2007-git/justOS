//! Emoji in text: colour pictures from an atlas (`emoji.qoi` and
//! `emoji.idx`, made by `tools/assets/gen_emoji.py`), drawn where a font
//! has no glyph for the character. The atlas is installed once
//! ([`install`]); text measures an emoji as a square of the font's size.

use crate::gfx::Canvas;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, Ordering};

/// The emoji pictures and their order.
pub struct Emoji {
    atlas: Canvas,
    cell: i32,
    cols: i32,
    /// (code point, cell), by code point.
    index: Vec<(u32, u32)>,
    /// The groups in the atlas' order, with their emoji.
    groups: Vec<(String, Vec<char>)>,
}

static EMOJI: AtomicPtr<Emoji> = AtomicPtr::new(core::ptr::null_mut());

/// Makes `e` the emoji of all text (once: it is never freed).
pub fn install(e: Emoji) {
    let old = EMOJI.swap(Box::into_raw(Box::new(e)), Ordering::AcqRel);
    // A second atlas leaks the first: text may still be drawing with it.
    let _ = old;
}

/// The installed emoji, if any.
pub fn get() -> Option<&'static Emoji> {
    let p = EMOJI.load(Ordering::Acquire);
    // SAFETY: set only from a leaked box, never freed.
    (!p.is_null()).then(|| unsafe { &*p })
}

/// Is `c` drawn as a picture of the atlas?
pub fn has(c: char) -> bool {
    get().is_some_and(|e| e.cell_of(c).is_some())
}

/// Characters that join or vary emoji and take no room of their own
/// (variation selectors, the zero-width joiner, skin tones).
pub fn invisible(c: char) -> bool {
    matches!(c as u32, 0xFE0E | 0xFE0F | 0x200D | 0x1F3FB..=0x1F3FF)
}

impl Emoji {
    /// The atlas `atlas` (cells of `cell` pixels in rows) with its index:
    /// a line per cell, the group, a tab and the code point in hex.
    pub fn new(atlas: Canvas, cell: i32, idx: &str) -> Option<Emoji> {
        if cell <= 0 {
            return None;
        }
        let cols = atlas.pixel_width() / cell;
        let rows = atlas.pixel_height() / cell;
        if cols <= 0 || rows <= 0 {
            return None;
        }
        let max_cells = (cols as usize).saturating_mul(rows as usize);
        let mut index = Vec::new();
        let mut groups: Vec<(String, Vec<char>)> = Vec::new();
        for (i, line) in idx.lines().enumerate() {
            if i >= max_cells {
                break;
            }
            let Some((g, hex)) = line.split_once('\t') else { continue };
            let Some(c) = u32::from_str_radix(hex.trim(), 16).ok().and_then(char::from_u32) else { continue };
            index.push((c as u32, i as u32));
            match groups.last_mut() {
                Some((name, list)) if name == g => list.push(c),
                _ => groups.push((String::from(g), alloc::vec![c])),
            }
        }
        index.sort_unstable();
        Some(Emoji { atlas, cell, cols, index, groups })
    }

    fn cell_of(&self, c: char) -> Option<u32> {
        self.index.binary_search_by_key(&(c as u32), |e| e.0).ok().map(|i| self.index[i].1)
    }

    /// The groups ("Faccine", "Cibo"...) and their emoji, in order.
    pub fn groups(&self) -> &[(String, Vec<char>)] {
        &self.groups
    }

    /// Draws `c` as a square of `size` units with its top-left corner at
    /// (`x`, `y`); false if the atlas has no picture for it.
    pub fn draw(&self, c: &mut Canvas, ch: char, x: i32, y: i32, size: i32) -> bool {
        let Some(cell) = self.cell_of(ch) else { return false };
        let k = c.scale();
        let d = size * k;
        if d <= 0 {
            return true;
        }
        let n = self.cell;
        let (sx, sy) = ((cell as i32 % self.cols) * n, (cell as i32 / self.cols) * n);
        let (px, py) = (x * k, y * k);
        let clip = c.pixel_clip();
        for j in 0..d {
            let yy = py + j;
            if yy < clip.y || yy >= clip.bottom() {
                continue;
            }
            // The source rows under this pixel (at least one).
            let y0 = j * n / d;
            let y1 = ((j + 1) * n / d).max(y0 + 1).min(n);
            for i in 0..d {
                let xx = px + i;
                if xx < clip.x || xx >= clip.right() {
                    continue;
                }
                let x0 = i * n / d;
                let x1 = ((i + 1) * n / d).max(x0 + 1).min(n);
                // Averaged with their alpha, so edges do not darken.
                let (mut r, mut g, mut b, mut a, mut cnt) = (0u32, 0u32, 0u32, 0u32, 0u32);
                for v in y0..y1 {
                    for u in x0..x1 {
                        let p = self.atlas.pixel(sx + u, sy + v);
                        let pa = p >> 24;
                        r += ((p >> 16) & 0xFF) * pa;
                        g += ((p >> 8) & 0xFF) * pa;
                        b += (p & 0xFF) * pa;
                        a += pa;
                        cnt += 1;
                    }
                }
                if a == 0 {
                    continue;
                }
                let color = ((a / cnt) << 24) | ((r / a) << 16) | ((g / a) << 8) | (b / a);
                c.blend_pixel(xx, yy, color);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_gives_cells_and_groups() {
        let atlas = Canvas::new(8, 8, 0xFFFF_0000);
        let e = Emoji::new(atlas, 4, "Faccine\t1f600\nFaccine\t1f603\nCibo\t1f34e\n").unwrap();
        assert_eq!(e.cell_of('😃'), Some(1));
        assert_eq!(e.cell_of('🍎'), Some(2));
        assert_eq!(e.cell_of('a'), None);
        assert_eq!(e.groups().len(), 2);
        assert_eq!(e.groups()[1].1, alloc::vec!['🍎']);
    }

    #[test]
    fn index_entries_past_atlas_capacity_are_ignored() {
        let atlas = Canvas::new(8, 4, 0xFFFF_0000);
        let e = Emoji::new(atlas, 4, "Faccine\t1f600\nFaccine\t1f603\nCibo\t1f34e\n").unwrap();
        assert_eq!(e.cell_of('😀'), Some(0));
        assert_eq!(e.cell_of('😃'), Some(1));
        assert_eq!(e.cell_of('🍎'), None);
    }

    #[test]
    fn an_emoji_is_drawn_in_its_square() {
        let atlas = Canvas::new(8, 4, 0xFF00_FF00);
        let e = Emoji::new(atlas, 4, "Faccine\t1f600\n").unwrap();
        let mut c = Canvas::new(10, 10, 0xFF00_0000);
        assert!(e.draw(&mut c, '😀', 2, 2, 3));
        assert_eq!(c.pixel(3, 3) & 0x00FF_FFFF, 0x00_FF00);
        assert_eq!(c.pixel(6, 6) & 0x00FF_FFFF, 0);
        assert!(!e.draw(&mut c, 'x', 0, 0, 3));
    }
}
