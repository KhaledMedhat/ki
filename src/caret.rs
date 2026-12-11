//! Caret positions on a laid-out line, including right-to-left text.
//!
//! DirectWrite already reorders mixed Arabic/Hebrew and Latin text for display, but
//! GPUI's own index <-> x helpers assume left-to-right. In a right-to-left run the
//! caret before a character sits at that glyph's right edge, and a selected range can
//! be several separate bands on screen. This works that out from the glyphs.

use gpui::{LineLayout, Pixels, px};

#[derive(Debug, Clone, Copy)]
struct Glyph {
    /// Byte offset of the first character of this glyph's cluster.
    index: usize,
    left: f32,
    right: f32,
    rtl: bool,
}

pub struct Caret {
    glyphs: Vec<Glyph>, // in visual order, left to right
    width: f32,
    len: usize,
}

fn strong_rtl(c: char) -> Option<bool> {
    let u = c as u32;
    let rtl = matches!(u, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF);
    if rtl {
        Some(true)
    } else if c.is_alphabetic() {
        Some(false)
    } else {
        None // digits, spaces, punctuation take the direction around them
    }
}

impl Caret {
    pub fn new(layout: &LineLayout, text: &str) -> Self {
        let pos = layout
            .runs
            .iter()
            .flat_map(|r| &r.glyphs)
            .map(|g| (g.index, f32::from(g.position.x)))
            .collect();
        Self::from_positions(pos, f32::from(layout.width), text)
    }

    /// `pos`: (byte index, left x) per glyph, in any order.
    fn from_positions(mut pos: Vec<(usize, f32)>, width: f32, text: &str) -> Self {
        pos.sort_by(|a, b| a.1.total_cmp(&b.1));
        let n = pos.len();
        let mut glyphs: Vec<Glyph> = vec![];
        let mut i = 0;
        while i < n {
            // Glyphs at the same x are one cell on screen: a ligature (Arabic lam-alef)
            // puts its later letters there with no width. Share the cell between them.
            let left = pos[i].1;
            let j = i + pos[i..].iter().take_while(|p| p.1 - left < 0.01).count();
            let right = pos.get(j).map_or(width, |p| p.1).max(left);
            let mut cell: Vec<usize> = pos[i..j].iter().map(|p| p.0).collect();
            cell.sort();
            cell.dedup();
            let w = (right - left) / cell.len() as f32;
            for (c, &index) in cell.iter().enumerate() {
                let strong = text[index.min(text.len())..]
                    .chars()
                    .next()
                    .and_then(strong_rtl);
                // Without a strong letter, a glyph is right-to-left when its neighbours
                // on screen run backwards through the text.
                let rtl = strong.unwrap_or_else(|| {
                    (j < n && pos[j].0 < index) || (i > 0 && pos[i - 1].0 > index)
                });
                let c = c as f32;
                let (l, r) = if rtl {
                    (right - (c + 1.) * w, right - c * w)
                } else {
                    (left + c * w, left + (c + 1.) * w)
                };
                glyphs.push(Glyph {
                    index,
                    left: l,
                    right: r,
                    rtl,
                });
            }
            i = j;
        }
        glyphs.sort_by(|a, b| a.left.total_cmp(&b.left));
        // Glyphs sharing a cluster (a letter and its marks) share its extent.
        glyphs.dedup_by(|b, a| {
            if a.index == b.index {
                a.left = a.left.min(b.left);
                a.right = a.right.max(b.right);
                true
            } else {
                false
            }
        });
        Self {
            glyphs,
            width,
            len: text.len(),
        }
    }

    /// The glyph whose cluster holds byte `i`.
    fn glyph_at(&self, i: usize) -> Option<&Glyph> {
        self.glyphs
            .iter()
            .filter(|g| g.index <= i)
            .max_by_key(|g| g.index)
    }

    /// x of the caret just before byte `i` (or at the end of the line).
    pub fn x(&self, i: usize) -> Pixels {
        if i >= self.len {
            // After the last character in text order.
            return px(match self.glyphs.iter().max_by_key(|g| g.index) {
                Some(g) if g.rtl => g.left,
                Some(g) => g.right,
                None => 0.,
            });
        }
        px(match self.glyph_at(i) {
            Some(g) if g.rtl => g.right,
            Some(g) => g.left,
            None => 0.,
        })
    }

    /// The character boundary (byte offset) whose caret is closest to `x`.
    pub fn index_at(&self, x: Pixels) -> usize {
        let x = f32::from(x);
        let mut best = (f32::MAX, 0);
        for i in self.glyphs.iter().map(|g| g.index).chain([self.len]) {
            let d = (f32::from(self.x(i)) - x).abs();
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1
    }

    /// On-screen bands covering bytes `a..b`, merged where they touch.
    pub fn bands(&self, a: usize, b: usize) -> Vec<(Pixels, Pixels)> {
        let mut out: Vec<(f32, f32)> = vec![];
        for g in self.glyphs.iter().filter(|g| g.index >= a && g.index < b) {
            match out.last_mut() {
                Some(last) if (last.1 - g.left).abs() < 0.5 => last.1 = g.right,
                _ => out.push((g.left, g.right)),
            }
        }
        out.into_iter().map(|(l, r)| (px(l), px(r))).collect()
    }

    pub fn width(&self) -> Pixels {
        px(self.width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_to_right() {
        let c = Caret::from_positions(vec![(0, 0.), (1, 10.), (2, 20.)], 30., "abc");
        assert_eq!(c.x(0), px(0.));
        assert_eq!(c.x(2), px(20.));
        assert_eq!(c.x(3), px(30.));
        assert_eq!(c.index_at(px(14.)), 1);
        assert_eq!(c.bands(0, 3), [(px(0.), px(30.))]);
    }

    #[test]
    fn right_to_left_inside_latin() {
        // "ab" + two Arabic letters (2 bytes each) + "c", shown as: a b [ل] [ا] c
        let text = "abال c";
        let pos = vec![(0, 0.), (1, 10.), (4, 20.), (2, 30.), (6, 40.), (7, 50.)];
        let c = Caret::from_positions(pos, 60., text);
        assert_eq!(c.x(2), px(40.)); // before ا: its right edge
        assert_eq!(c.x(4), px(30.)); // before ل: its right edge
        assert_eq!(c.x(6), px(40.)); // after the Arabic run, before the space
        assert_eq!(c.index_at(px(31.)), 4);
        // Selecting "bا" is two separate bands on screen.
        assert_eq!(c.bands(1, 4), [(px(10.), px(20.)), (px(30.), px(40.))]);
    }

    #[test]
    fn all_right_to_left_line_ends_on_the_left() {
        let c = Caret::from_positions(vec![(2, 0.), (0, 10.)], 20., "ال");
        assert_eq!(c.x(0), px(20.));
        assert_eq!(c.x(4), px(0.));
    }

    #[test]
    fn ligature_splits_its_cell() {
        // "الالq" as DirectWrite lays it out: the lam-alef ligature puts both letters at 8.
        let pos = vec![(6, 0.), (2, 8.), (4, 8.), (0, 16.), (8, 24.)];
        let c = Caret::from_positions(pos, 32., "الالq");
        assert_eq!(c.x(2), px(16.)); // before the ligature's lam: its right edge
        assert_eq!(c.x(4), px(12.)); // between lam and alef inside the ligature
        assert_eq!(c.x(6), px(8.));
        assert_eq!(c.bands(2, 6), [(px(8.), px(16.))]);
        assert_eq!(c.bands(4, 8), [(px(0.), px(12.))]);
    }
}
