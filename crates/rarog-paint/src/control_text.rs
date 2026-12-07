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
const FONT: &[u8] = include_bytes!("../assets/DejaVuSansMono.ttf");

/// UTF-8 byte offsets with the caret marking the active end of the range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlTextSelection {
    pub anchor: usize,
    pub caret: usize,
}

/// Rasterizes the single-line control value with a bundled fallback font.
pub struct ControlTextRasterizer {
    font: FontRef<'static>,
}

impl ControlTextRasterizer {
    pub fn new() -> Result<Self, &'static str> {
        let font = FontRef::new(FONT).map_err(|_| "invalid OpenType data")?;
        Ok(Self { font })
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
        let height = (content.size.height as i32).min(LINE_HEIGHT);
        let field_width = (content.size.width as i32).min(MAX_BITMAP_WIDTH);
        let has_selection = selection.is_some_and(|range| range.anchor != range.caret);
        if height <= 0
            || field_width <= 0
            || (color.a == 0 && !has_selection)
            || (value.is_empty() && selection.is_none())
            || !(content.origin.x + content.size.width).is_finite()
            || !(content.origin.y + content.size.height).is_finite()
        {
            return Ok(None);
        }

        let size = Size::new(FONT_SIZE);
        let location = LocationRef::default();
        let metrics = self.font.glyph_metrics(size, location);
        let charmap = self.font.charmap();
        let glyphs = || {
            value
                .char_indices()
                .take(MAX_TEXT_SCALARS)
                .map(|(index, character)| {
                    let id = charmap.map(character).unwrap_or(GlyphId::NOTDEF);
                    let advance = metrics.advance_width(id).unwrap_or_default();
                    (index + character.len_utf8(), id, advance)
                })
        };
        let mut line_advance = 0.0_f32;
        let mut caret_advance = 0.0_f32;
        let mut anchor_advance = 0.0_f32;
        let (anchor, caret) = selection.map_or((0, 0), |range| (range.anchor, range.caret));
        for (byte_end, _, advance) in glyphs() {
            line_advance += advance;
            if byte_end <= caret {
                caret_advance = line_advance;
            }
            if byte_end <= anchor {
                anchor_advance = line_advance;
            }
        }
        let end = line_advance.ceil() as i32;
        let width = field_width.min((end + i32::from(selection.is_some())).max(1));
        let caret_x = selection.map(|_| caret_advance.ceil() as i32);
        let offset = caret_x.map_or(0, |x| (x - width / 2).clamp(0, end + 1 - width));
        let selection_columns = caret_x.filter(|_| has_selection).map_or(0..0, |x| {
            let anchor_x = anchor_advance.ceil() as i32;
            let start = anchor_x.min(x) - offset;
            let end = anchor_x.max(x) - offset;
            start.clamp(0, width) as usize..end.max(start + 1).clamp(0, width) as usize
        });
        let baseline =
            self.font.metrics(size, location).ascent.round() - ((LINE_HEIGHT - height) / 2) as f32;

        let outlines = self.font.outline_glyphs();
        let mut path = ControlTextPath {
            commands: Vec::new(),
            x: 0.0,
            baseline,
        };
        let mut pen = 0.0_f32;
        for (_, id, advance) in glyphs() {
            path.x = pen.round() - offset as f32;
            pen += advance;
            let Some(bounds) = metrics.bounds(id) else {
                continue;
            };
            if path.x + bounds.x_min >= width as f32 || path.x + bounds.x_max <= 0.0 {
                continue;
            }
            if let Some(outline) = outlines.get(id) {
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
        if let Some(caret_x) = caret_x.filter(|_| !has_selection) {
            let column = (caret_x - offset) as usize;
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
}
