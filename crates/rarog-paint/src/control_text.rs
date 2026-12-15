use super::blend_over;
use rarog_resources::{DecodedImage, ImageResourceError};
use rarog_types::{Color, Rect};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use zeno::{Command, Mask, Point};

const FONT_SIZE: f32 = 14.0;
const LINE_HEIGHT: i32 = 17;
const MAX_BITMAP_WIDTH: i32 = 2048;
const MAX_TEXT_SCALARS: usize = 1024;
const SELECTION_BACKGROUND: Color = Color::rgb(35, 89, 158);

/// UTF-8 byte offsets with the caret marking the active end of the range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlTextSelection {
    pub anchor: usize,
    pub caret: usize,
}

/// Rasterizes the single-line control value with the regular document fonts.
pub struct ControlTextRasterizer {
    fonts: [FontRef<'static>; 2],
}

struct ControlGlyph {
    byte_end: usize,
    outline: Option<(usize, GlyphId)>,
    advance: f32,
}

struct ControlTextLine {
    width: i32,
    offset: i32,
    caret: i32,
    anchor: i32,
}

impl ControlTextRasterizer {
    pub fn new() -> Result<Self, &'static str> {
        let fonts = super::glyphs::bundled_fonts(0).ok_or("invalid OpenType data")?;
        Ok(Self { fonts })
    }

    pub fn rasterize(
        &self,
        content: Rect,
        color: Color,
        value: &str,
        focused: bool,
    ) -> Result<Option<(DecodedImage, Rect)>, ImageResourceError> {
        self.rasterize_with_caret(content, color, value, focused.then_some(value.len()))
    }

    /// Paint a caret at a UTF-8 byte offset, clamped to the rasterized text.
    pub fn rasterize_with_caret(
        &self,
        content: Rect,
        color: Color,
        value: &str,
        caret: Option<usize>,
    ) -> Result<Option<(DecodedImage, Rect)>, ImageResourceError> {
        self.rasterize_with_selection(
            content,
            color,
            value,
            caret.map(|caret| ControlTextSelection {
                anchor: caret,
                caret,
            }),
        )
    }

    /// Paint the focused range, clamped to the rasterized text and content box.
    pub fn rasterize_with_selection(
        &self,
        content: Rect,
        color: Color,
        value: &str,
        selection: Option<ControlTextSelection>,
    ) -> Result<Option<(DecodedImage, Rect)>, ImageResourceError> {
        self.rasterize_in_view(content, color, value, selection, None)
    }

    /// Paint using a previous horizontal offset when the active edge remains visible.
    pub fn rasterize_in_view(
        &self,
        content: Rect,
        color: Color,
        value: &str,
        selection: Option<ControlTextSelection>,
        horizontal_offset: Option<i32>,
    ) -> Result<Option<(DecodedImage, Rect)>, ImageResourceError> {
        let height = (content.size.height as i32).min(LINE_HEIGHT);
        let has_selection = selection.is_some_and(|range| range.anchor != range.caret);
        if height <= 0
            || (color.a == 0 && !has_selection)
            || (value.is_empty() && selection.is_none())
            || !(content.origin.x + content.size.width).is_finite()
            || !(content.origin.y + content.size.height).is_finite()
        {
            return Ok(None);
        }

        let Some(ControlTextLine {
            width,
            offset,
            caret,
            anchor,
        }) = self.line(content.size.width, value, selection, horizontal_offset)
        else {
            return Ok(None);
        };
        let selection_columns = if has_selection {
            let start = anchor.min(caret) - offset;
            let end = anchor.max(caret) - offset;
            start.clamp(0, width) as usize..end.max(start + 1).clamp(0, width) as usize
        } else {
            0..0
        };
        let size = Size::new(FONT_SIZE);
        let location = LocationRef::default();
        let metrics = self
            .fonts
            .each_ref()
            .map(|font| font.glyph_metrics(size, location));
        let baseline = self.fonts[0].metrics(size, location).ascent.round()
            - ((LINE_HEIGHT - height) / 2) as f32;

        let outlines = self.fonts.each_ref().map(|font| font.outline_glyphs());
        let mut path = ControlTextPath {
            commands: Vec::new(),
            x: 0.0,
            baseline,
        };
        let mut pen = 0.0_f32;
        for glyph in self.glyphs(value) {
            let Some((face, id)) = glyph.outline else {
                continue;
            };
            path.x = pen.round() - offset as f32;
            pen += glyph.advance;
            let Some(bounds) = metrics[face].bounds(id) else {
                continue;
            };
            if path.x + bounds.x_min >= width as f32 || path.x + bounds.x_max <= 0.0 {
                continue;
            }
            if let Some(outline) = outlines[face].get(id) {
                let start = path.commands.len();
                if outline
                    .draw(DrawSettings::unhinted(size, location), &mut path)
                    .is_err()
                {
                    path.commands.truncate(start);
                }
            }
        }

        let (mask, _) = Mask::new(path.commands.as_slice())
            .size(width as u32, height as u32)
            .render();
        let mut pixels: Vec<_> = mask
            .into_iter()
            .enumerate()
            .map(|(index, coverage)| {
                if selection_columns.contains(&(index % width as usize)) {
                    blend_over(
                        SELECTION_BACKGROUND,
                        Color {
                            a: coverage,
                            ..Color::WHITE
                        },
                    )
                } else {
                    Color {
                        a: ((u16::from(coverage) * u16::from(color.a) + 127) / 255) as u8,
                        ..color
                    }
                }
            })
            .collect();
        if selection.is_some() && !has_selection {
            let column = (caret - offset) as usize;
            for row in pixels.chunks_exact_mut(width as usize) {
                row[column] = color;
            }
        }

        let rect = Rect::new(
            content.origin.x,
            content.origin.y + ((content.size.height - height as f32) / 2.0).floor(),
            width as f32,
            height as f32,
        );
        Ok(Some((
            DecodedImage::try_new(width as u32, height as u32, pixels)?,
            rect,
        )))
    }

    /// Resolve a content-relative x to a sorted UTF-8 caret boundary and the visible line offset.
    pub fn caret_at_x(
        &self,
        width: f32,
        value: &str,
        presented_selection: Option<ControlTextSelection>,
        presented_offset: Option<i32>,
        boundaries: &[usize],
        x: f32,
    ) -> Option<(usize, i32)> {
        if !x.is_finite() {
            return None;
        }
        let line = self.line(width, value, presented_selection, presented_offset)?;
        let x = x.clamp(0.0, line.width as f32) + line.offset as f32;
        let mut advance = 0.0_f32;
        std::iter::once((0, 0.0))
            .chain(self.glyphs(value).map(|glyph| {
                advance += glyph.advance;
                (glyph.byte_end, advance.ceil())
            }))
            .filter(|(byte, _)| boundaries.binary_search(byte).is_ok())
            .min_by(|(_, a), (_, b)| (x - a).abs().total_cmp(&(x - b).abs()))
            .map(|(byte, _)| (byte, line.offset))
    }

    fn line(
        &self,
        width: f32,
        value: &str,
        selection: Option<ControlTextSelection>,
        horizontal_offset: Option<i32>,
    ) -> Option<ControlTextLine> {
        let field_width = (width as i32).min(MAX_BITMAP_WIDTH);
        if !width.is_finite() || field_width <= 0 {
            return None;
        }
        let mut line_advance = 0.0_f32;
        let mut caret_advance = 0.0_f32;
        let mut anchor_advance = 0.0_f32;
        let (anchor, caret) = selection.map_or((0, 0), |range| (range.anchor, range.caret));
        for glyph in self.glyphs(value) {
            line_advance += glyph.advance;
            if glyph.byte_end <= caret {
                caret_advance = line_advance;
            }
            if glyph.byte_end <= anchor {
                anchor_advance = line_advance;
            }
        }
        let end = line_advance.ceil() as i32;
        let width = field_width.min((end + i32::from(selection.is_some())).max(1));
        let caret = caret_advance.ceil() as i32;
        let max_offset = end + 1 - width;
        let offset = horizontal_offset.map_or_else(
            || (caret - width / 2).clamp(0, max_offset),
            |offset| offset.clamp((caret + 1 - width).max(0), caret.min(max_offset)),
        );
        Some(ControlTextLine {
            width,
            offset,
            caret,
            anchor: anchor_advance.ceil() as i32,
        })
    }

    fn glyphs<'a>(&'a self, value: &'a str) -> impl Iterator<Item = ControlGlyph> + 'a {
        let metrics = self
            .fonts
            .each_ref()
            .map(|font| font.glyph_metrics(Size::new(FONT_SIZE), LocationRef::default()));
        let charmaps = self.fonts.each_ref().map(|font| font.charmap());
        value
            .char_indices()
            .take(MAX_TEXT_SCALARS)
            .map(move |(index, character)| {
                let byte_end = index + character.len_utf8();
                // Preserve UTF-8 caret boundaries without adding a missing-glyph cell.
                if super::glyphs::is_shaping_control(character) {
                    return ControlGlyph {
                        byte_end,
                        outline: None,
                        advance: 0.0,
                    };
                }
                let (face, id) = charmaps
                    .iter()
                    .enumerate()
                    .find_map(|(face, map)| map.map(character).map(|id| (face, id)))
                    .unwrap_or((0, GlyphId::NOTDEF));
                let advance = metrics[face].advance_width(id).unwrap_or_default();
                ControlGlyph {
                    byte_end,
                    outline: Some((face, id)),
                    advance,
                }
            })
    }
}

struct ControlTextPath {
    commands: Vec<Command>,
    x: f32,
    baseline: f32,
}

impl ControlTextPath {
    fn point(&self, x: f32, y: f32) -> Point {
        Point::new(self.x + x, self.baseline - y)
    }
}

impl OutlinePen for ControlTextPath {
    fn move_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::MoveTo(self.point(x, y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::LineTo(self.point(x, y)));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.commands
            .push(Command::QuadTo(self.point(cx, cy), self.point(x, y)));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.commands.push(Command::CurveTo(
            self.point(cx0, cy0),
            self.point(cx1, cy1),
            self.point(x, y),
        ));
    }

    fn close(&mut self) {
        self.commands.push(Command::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_ink_and_caret_share_the_same_metrics() {
        let rasterizer = ControlTextRasterizer::new().unwrap();
        let content = Rect::new(0.0, 0.0, 96.0, 17.0);
        let draw = |text: &str| {
            rasterizer
                .rasterize(content, Color::BLACK, text, false)
                .unwrap()
                .unwrap()
                .0
        };
        // The bundled monospace face lacks Cyrillic Omega and the smiling face.
        let missing = draw("\u{10ffff}");
        assert_eq!(draw("A😀\u{fe0f}Я"), draw("A😀Я"));
        for symbol in ["Ѡ", "😀", "😀\u{fe0f}"] {
            let glyph = draw(symbol);
            assert!(glyph.pixels().iter().any(|pixel| pixel.a != 0));
            assert_ne!(glyph, missing);
            let prefix = format!("A{symbol}");
            let value = format!("{prefix}Я");
            let boundaries = [0, 1, prefix.len(), value.len()];
            let caret = draw(&prefix).width();
            assert_eq!(
                rasterizer.caret_at_x(96.0, &value, None, None, &boundaries, caret as f32),
                Some((prefix.len(), 0))
            );
            let selection = ControlTextSelection {
                anchor: 1,
                caret: prefix.len(),
            };
            let (image, _) = rasterizer
                .rasterize_with_selection(content, Color::BLACK, &value, Some(selection))
                .unwrap()
                .unwrap();
            assert_eq!(image.pixel(caret - 1, 0), Some(SELECTION_BACKGROUND));
            assert_eq!(image.pixel(caret, 0).unwrap().a, 0);
        }
    }

    #[test]
    fn glyphs_differ_and_overflow_keeps_the_caret_inside_the_control() {
        let rasterizer = ControlTextRasterizer::new().unwrap();
        let content = Rect::new(4.0, 6.0, 18.0, 12.0);
        let draw = |text, focused| {
            rasterizer
                .rasterize(content, Color::BLACK, text, focused)
                .unwrap()
                .unwrap()
        };
        let (ones, _) = draw("ii", false);
        let (wide, _) = draw("WW", false);
        assert_eq!(ones.width(), wide.width());
        assert_ne!(ones.pixels(), wide.pixels());
        assert!(ones.pixels().iter().any(|pixel| pixel.a > 0));
        assert!(wide.pixels().iter().any(|pixel| pixel.a == 0));

        let (long, rect) = draw("abcdefghijklmnop", true);
        assert_eq!(rect, content);
        for y in 0..long.height() {
            assert_eq!(long.pixel(long.width() - 1, y), Some(Color::BLACK));
        }
        let (suffix, _) = draw("              op", true);
        assert_eq!(long, suffix);
    }

    #[test]
    fn a_moved_caret_uses_the_byte_offset_and_stays_visible_on_overflow() {
        let rasterizer = ControlTextRasterizer::new().unwrap();
        let value = "éabcdefghijkl";
        let content = Rect::new(0.0, 0.0, 24.0, 17.0);
        let draw = |offset| {
            rasterizer
                .rasterize_with_caret(content, Color::BLACK, value, Some(offset))
                .unwrap()
                .unwrap()
                .0
        };
        let start = draw(0);
        let first = draw("é".len());
        let middle = draw("éabcdef".len());
        let end = draw(value.len());
        let caret_column = |image: &DecodedImage| {
            (0..image.width())
                .find(|&x| (0..image.height()).all(|y| image.pixel(x, y) == Some(Color::BLACK)))
                .unwrap()
        };
        assert_eq!(caret_column(&start), 0);
        assert_eq!(draw(1), start);
        assert!(caret_column(&first) > 0);
        assert_eq!(caret_column(&middle), 12);
        assert_eq!(caret_column(&end), 23);
        assert_ne!(first, middle);
    }

    #[test]
    fn selection_paints_exact_advance_span_and_clips_to_the_control() {
        let rasterizer = ControlTextRasterizer::new().unwrap();
        let content = Rect::new(0.0, 0.0, 80.0, 17.0);
        let value = "A éB";
        let measure = |prefix| {
            rasterizer
                .rasterize(content, Color::BLACK, prefix, false)
                .unwrap()
                .unwrap()
                .0
                .width()
        };
        let selection = ControlTextSelection {
            anchor: "A ".len(),
            caret: "A é".len(),
        };
        let draw = |content, range| {
            rasterizer
                .rasterize_with_selection(content, Color::BLACK, value, Some(range))
                .unwrap()
                .unwrap()
        };
        let (forward, _) = draw(content, selection);
        let reverse = ControlTextSelection {
            anchor: selection.caret,
            caret: selection.anchor,
        };
        assert_eq!(forward, draw(content, reverse).0);
        let (start, end) = (measure("A "), measure("A é"));
        for x in 0..forward.width() {
            let pixel = forward.pixel(x, 0).unwrap();
            if (start..end).contains(&x) {
                assert_eq!(pixel, SELECTION_BACKGROUND);
            } else {
                assert_eq!(pixel.a, 0);
            }
        }
        assert!((start..end).any(|x| (1..forward.height()).any(|y| {
            forward
                .pixel(x, y)
                .is_some_and(|pixel| pixel != SELECTION_BACKGROUND)
        })));
        let narrow = Rect::new(0.0, 0.0, 4.0, 17.0);
        let (clipped, rect) = draw(narrow, selection);
        assert_eq!(rect, narrow);
        assert_eq!(clipped.pixel(0, 0), Some(SELECTION_BACKGROUND));
    }

    #[test]
    fn caret_hit_uses_the_painted_scroll_offset_and_skips_non_grapheme_boundaries() {
        let rasterizer = ControlTextRasterizer::new().unwrap();
        let value = "Ae\u{301}Babcdefgh";
        let content = Rect::new(0.0, 0.0, 24.0, 17.0);
        let caret = "Ae\u{301}Babc".len();
        let selection = ControlTextSelection {
            anchor: caret,
            caret,
        };
        let (image, _) = rasterizer
            .rasterize_with_selection(content, Color::BLACK, value, Some(selection))
            .unwrap()
            .unwrap();
        let column = (0..image.width())
            .find(|&x| (0..image.height()).all(|y| image.pixel(x, y) == Some(Color::BLACK)))
            .unwrap();
        let boundaries = [0, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];
        let (hit, offset) = rasterizer
            .caret_at_x(
                content.size.width,
                value,
                Some(selection),
                None,
                &boundaries,
                column as f32,
            )
            .unwrap();
        assert_eq!(hit, caret);
        assert!(offset > 0);
        assert_eq!(
            rasterizer.caret_at_x(content.size.width, value, None, None, &boundaries, 18.0),
            Some(("Ae\u{301}".len(), 0))
        );
        let (clicked, offset) = rasterizer
            .caret_at_x(
                content.size.width,
                value,
                Some(selection),
                None,
                &boundaries,
                3.0,
            )
            .unwrap();
        let (clicked_frame, _) = rasterizer
            .rasterize_in_view(
                content,
                Color::BLACK,
                value,
                Some(ControlTextSelection {
                    anchor: clicked,
                    caret: clicked,
                }),
                Some(offset),
            )
            .unwrap()
            .unwrap();
        assert!((0..8).any(|x| {
            (0..clicked_frame.height()).all(|y| clicked_frame.pixel(x, y) == Some(Color::BLACK))
        }));
    }
}
