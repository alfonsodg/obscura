//! Invisible text layer for raster PDF pages.
//!
//! Each painted text run is written with text render mode 3 (neither fill nor
//! stroke) on top of the page raster, so the page looks the same while copy,
//! search, and extraction return the real text. Characters are mapped to
//! single-byte codes of non-embedded Helvetica fonts, 255 distinct characters
//! per font, and every font carries a `/ToUnicode` CMap with the real code
//! points. All glyph widths are declared as 500 units and each run is stretched
//! with `Tz` to its measured width, so extractors see the layout's geometry.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use obscura_js::PaintedTextRun;

const CODES_PER_FONT: usize = 255;
const DECLARED_GLYPH_WIDTH: f32 = 500.0;
const MIN_HORIZONTAL_SCALE: f32 = 1.0;
const MAX_HORIZONTAL_SCALE: f32 = 10_000.0;
const MIN_FONT_SIZE_PT: f32 = 0.1;
/// Bound on distinct characters one document may map. Further characters are
/// dropped from the text layer; the raster is unaffected.
const MAX_DISTINCT_CHARS: usize = CODES_PER_FONT * 16;

/// The text painted into one page slice and how it maps onto the PDF page.
#[derive(Clone, Debug)]
pub(crate) struct PageText {
    pub runs: Vec<PaintedTextRun>,
    pub points_per_css_pixel: f32,
    pub slice_height_css: f32,
}

#[derive(Default)]
pub(crate) struct TextLayer {
    chars: Vec<char>,
    codes: HashMap<char, usize>,
}

impl TextLayer {
    pub fn font_count(&self) -> usize {
        self.chars.len().div_ceil(CODES_PER_FONT)
    }

    fn code_for(&mut self, c: char) -> Option<(usize, u8)> {
        let index = match self.codes.get(&c) {
            Some(&index) => index,
            None => {
                if self.chars.len() >= MAX_DISTINCT_CHARS {
                    return None;
                }
                self.chars.push(c);
                self.codes.insert(c, self.chars.len() - 1);
                self.chars.len() - 1
            }
        };
        Some((index / CODES_PER_FONT, (index % CODES_PER_FONT) as u8 + 1))
    }

    /// Content-stream operators for one page, plus the fonts it uses. `left`
    /// and `image_top` locate the raster's top-left corner in PDF points.
    pub fn page_commands(
        &mut self,
        text: &PageText,
        left: f32,
        image_top: f32,
    ) -> (String, BTreeSet<usize>) {
        let mut commands = String::new();
        let mut used = BTreeSet::new();
        for run in &text.runs {
            if !(run.baseline_y >= 0.0 && run.baseline_y <= text.slice_height_css)
                || !run.x.is_finite()
                || !run.width.is_finite()
                || run.width <= 0.0
            {
                continue;
            }
            let font_size = run.font_size * text.points_per_css_pixel;
            if !font_size.is_finite() || font_size < MIN_FONT_SIZE_PT {
                continue;
            }
            // (font, code) per character; characters that cannot be mapped
            // keep their slot so the remaining text stays positioned.
            let mapped: Vec<Option<(usize, u8)>> =
                run.text.chars().map(|c| self.code_for(c)).collect();
            let total = mapped.len();
            if total == 0 {
                continue;
            }
            let x = left + run.x * text.points_per_css_pixel;
            let y = image_top - run.baseline_y * text.points_per_css_pixel;
            let width = run.width * text.points_per_css_pixel;
            let mut start = 0;
            while start < total {
                let Some((font, _)) = mapped[start] else {
                    start += 1;
                    continue;
                };
                let mut end = start;
                let mut hex = String::new();
                while end < total {
                    match mapped[end] {
                        Some((f, code)) if f == font => {
                            let _ = write!(hex, "{code:02X}");
                            end += 1;
                        }
                        _ => break,
                    }
                }
                let natural = (end - start) as f32 * DECLARED_GLYPH_WIDTH / 1000.0 * font_size;
                let target = width * (end - start) as f32 / total as f32;
                let scale = (100.0 * target / natural)
                    .clamp(MIN_HORIZONTAL_SCALE, MAX_HORIZONTAL_SCALE);
                let segment_x = x + width * start as f32 / total as f32;
                used.insert(font);
                let _ = write!(
                    commands,
                    "BT\n3 Tr\n/TL{font} {font_size:.3} Tf\n{scale:.2} Tz\n1 0 0 1 {segment_x:.3} {y:.3} Tm\n<{hex}> Tj\nET\n"
                );
                start = end;
            }
        }
        (commands, used)
    }

    /// Dictionary of font `font`, referring to its ToUnicode stream object.
    pub fn font_dictionary(&self, font: usize, to_unicode_id: usize) -> String {
        let chars = self.font_chars(font);
        let mut names = String::new();
        let mut widths = String::new();
        for c in chars {
            let cp = *c as u32;
            if cp <= 0xFFFF {
                let _ = write!(names, " /uni{cp:04X}");
            } else {
                let _ = write!(names, " /u{cp:X}");
            }
            let _ = write!(widths, " {DECLARED_GLYPH_WIDTH:.0}");
        }
        format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 1 /LastChar {} /Widths [{} ] /Encoding << /Type /Encoding /Differences [1{} ] >> /ToUnicode {to_unicode_id} 0 R >>",
            chars.len(),
            widths.trim_end(),
            names,
        )
    }

    /// Body of the ToUnicode CMap stream for font `font`.
    pub fn to_unicode_cmap(&self, font: usize) -> String {
        let chars = self.font_chars(font);
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
        );
        for (block, chunk) in chars.chunks(100).enumerate() {
            let _ = writeln!(cmap, "{} beginbfchar", chunk.len());
            for (offset, c) in chunk.iter().enumerate() {
                let code = block * 100 + offset + 1;
                let mut units = [0u16; 2];
                let encoded = c.encode_utf16(&mut units);
                let mut value = String::new();
                for unit in encoded.iter() {
                    let _ = write!(value, "{unit:04X}");
                }
                let _ = writeln!(cmap, "<{code:02X}> <{value}>");
            }
            cmap.push_str("endbfchar\n");
        }
        cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        cmap
    }

    fn font_chars(&self, font: usize) -> &[char] {
        let start = font * CODES_PER_FONT;
        let end = (start + CODES_PER_FONT).min(self.chars.len());
        self.chars.get(start..end).unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, x: f32, baseline_y: f32, width: f32) -> PaintedTextRun {
        PaintedTextRun {
            text: text.to_owned(),
            x,
            baseline_y,
            width,
            font_size: 16.0,
        }
    }

    fn page(runs: Vec<PaintedTextRun>) -> PageText {
        PageText {
            runs,
            points_per_css_pixel: 0.5,
            slice_height_css: 100.0,
        }
    }

    #[test]
    fn positions_runs_in_pdf_space_and_stays_invisible() {
        let mut layer = TextLayer::default();
        let (commands, fonts) =
            layer.page_commands(&page(vec![run("Hi", 10.0, 40.0, 20.0)]), 30.0, 700.0);
        assert!(commands.contains("3 Tr"));
        assert!(commands.contains("/TL0 8.000 Tf"));
        // x = 30 + 10 * 0.5, y = 700 - 40 * 0.5
        assert!(commands.contains("1 0 0 1 35.000 680.000 Tm"));
        // natural width 2 * 0.5 * 8 = 8pt, target 10pt
        assert!(commands.contains("125.00 Tz"));
        assert!(commands.contains("<0102> Tj"));
        assert_eq!(fonts.into_iter().collect::<Vec<_>>(), vec![0]);
    }

    #[test]
    fn maps_unicode_through_to_unicode() {
        let mut layer = TextLayer::default();
        layer.page_commands(&page(vec![run("Caf\u{e9} \u{1F600}", 0.0, 10.0, 50.0)]), 0.0, 100.0);
        let cmap = layer.to_unicode_cmap(0);
        assert!(cmap.contains("<04> <00E9>"));
        assert!(cmap.contains("<06> <D83DDE00>"));
        let font = layer.font_dictionary(0, 9);
        assert!(font.contains("/uni00E9"));
        assert!(font.contains("/ToUnicode 9 0 R"));
    }

    #[test]
    fn drops_runs_outside_the_page_slice() {
        let mut layer = TextLayer::default();
        let (commands, fonts) = layer.page_commands(
            &page(vec![run("up", 0.0, -1.0, 10.0), run("down", 0.0, 101.0, 10.0)]),
            0.0,
            100.0,
        );
        assert!(commands.is_empty());
        assert!(fonts.is_empty());
    }

    #[test]
    fn spills_into_a_second_font_after_255_characters() {
        let mut layer = TextLayer::default();
        let text: String = (0..300u32).map(|i| char::from_u32(0x4E00 + i).unwrap()).collect();
        let (commands, fonts) =
            layer.page_commands(&page(vec![run(&text, 0.0, 10.0, 300.0)]), 0.0, 100.0);
        assert_eq!(layer.font_count(), 2);
        assert_eq!(fonts.into_iter().collect::<Vec<_>>(), vec![0, 1]);
        assert!(commands.contains("/TL1 "));
    }
}
