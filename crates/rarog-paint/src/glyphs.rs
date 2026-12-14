use super::{Framebuffer, blend_over, intersection, pixel_bounds};
use rarog_layout::{
    FontCoverage, FontFace, FontFaceId, FontFamily, FontMetrics, FontRun, FragmentText,
    PositionedGlyph, ShapedRun, TextDirection, TextRange, grapheme_boundaries,
    shaping_requests_with_font_runs, visual_bidi_runs,
};
use rarog_text_opentype::OpenTypeShapingBackend;
use rarog_types::{Color, Point, Rect};
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::sync::{Arc, OnceLock};
use zeno::{Command, Mask};

const SHAPING_SIZE: f32 = 16.0;
const MASK_TILE: u32 = 256;
const BOLD_FACE_START: usize = 2;
const FONT_DATA: [&[u8]; 4] = [
    include_bytes!("../assets/DejaVuSansMono.ttf"),
    include_bytes!("../assets/DejaVuSans.ttf"),
    include_bytes!("../assets/DejaVuSansMono-Bold.ttf"),
    include_bytes!("../assets/DejaVuSans-Bold.ttf"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Glyph {
    face: FontFaceId,
    id: u32,
    position: Point,
}

/// Positioned OpenType outlines for one layout text fragment.
#[derive(Debug, PartialEq)]
pub struct GlyphRun {
    glyphs: Box<[Glyph]>,
    font_size: f32,
    first_face: usize,
    horizontal_scale: f32,
    layout_width: f32,
    layout_height: f32,
    local_paint_bounds: Rect,
}

struct DocumentShaper {
    backend: OpenTypeShapingBackend,
    faces: [FontFace; 4],
}

impl DocumentShaper {
    fn new() -> Option<Self> {
        let mut backend = OpenTypeShapingBackend::default();
        let faces = [
            (0, "DejaVu Sans Mono"),
            (1, "DejaVu Sans"),
            (2, "DejaVu Sans Mono Bold"),
            (3, "DejaVu Sans Bold"),
        ]
        .map(|(id, name)| FontFace {
            id: FontFaceId::new(id),
            family: FontFamily(name.into()),
            coverage: FontCoverage::LastResort,
            metrics: FontMetrics {
                ascent: 14.0,
                descent: 4.0,
                line_gap: 0.0,
            },
            advance: 8.0,
        });
        for (face, data) in faces.iter().zip(FONT_DATA) {
            backend
                .register_face(face.id, Arc::from(data), 0, SHAPING_SIZE)
                .ok()?;
        }
        Some(Self { backend, faces })
    }

    fn shape(
        &self,
        text: &str,
        first_face: usize,
        fonts: &[FontRef<'_>; 2],
    ) -> Option<Vec<ShapedRun>> {
        let charmaps = fonts.each_ref().map(|font| font.charmap());
        let characters = text.chars().collect::<Vec<_>>();
        let boundaries = grapheme_boundaries(text);
        let mut fonts: Vec<FontRun> = Vec::new();
        for pair in boundaries.windows(2) {
            let range = TextRange::new(pair[0], pair[1]);
            // Join controls and variation selectors affect shaping without standalone outlines.
            let cluster = characters[range.start..range.end]
                .iter()
                .copied()
                .filter(|&character| {
                    !matches!(
                        character,
                        '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}'
                    )
                });
            let face = charmaps
                .iter()
                .position(|charmap| {
                    cluster
                        .clone()
                        .all(|character| charmap.map(character).is_some())
                })
                .unwrap_or(0);
            let face = self.faces[first_face + face].id;
            if let Some(last) = fonts.last_mut().filter(|last| last.face == face) {
                last.range.end = range.end;
            } else {
                fonts.push(FontRun { face, range });
            }
        }
        let offsets = text
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(text.len()))
            .collect::<Vec<_>>();
        shaping_requests_with_font_runs(text, &fonts)
            .into_iter()
            .map(|mut request| {
                let run = request.run;
                let run_text = &text[offsets[run.range.start]..offsets[run.range.end]];
                request.run.range = TextRange::new(0, run.range.end - run.range.start);
                let mut shaped = self
                    .backend
                    .try_shape_run(
                        run_text,
                        &request,
                        &self.faces[usize::from(run.face.value())],
                    )
                    .ok()?;
                shaped.run = run;
                for glyph in &mut shaped.glyphs {
                    glyph.source.start += run.range.start;
                    glyph.source.end += run.range.start;
                }
                Some(shaped)
            })
            .collect()
    }
}

impl GlyphRun {
    pub(super) fn shape(
        fragment: &FragmentText,
        rect: Rect,
        font_size: f32,
        font_weight: f32,
    ) -> Option<Arc<Self>> {
        if !(font_size > 0.0 && rect.size.width > 0.0 && rect.size.height > 0.0) {
            return None;
        }
        let text = fragment
            .value
            .trim_end_matches(['\r', '\n', '\u{2028}', '\u{2029}']);
        if text.chars().all(char::is_whitespace) {
            return None;
        }
        // With faces at 400 and 700, CSS matches requests above 500 to the bold face.
        let first_face = if font_weight > 500.0 {
            BOLD_FACE_START
        } else {
            0
        };
        let fonts = [
            FontRef::new(FONT_DATA[first_face]).ok()?,
            FontRef::new(FONT_DATA[first_face + 1]).ok()?,
        ];
        // The shared data contains immutable bundled fonts and no document state.
        static SHAPER: OnceLock<Option<DocumentShaper>> = OnceLock::new();
        let shaped = SHAPER
            .get_or_init(DocumentShaper::new)
            .as_ref()?
            .shape(text, first_face, &fonts)?;
        let advance: f32 = shaped.iter().map(|run| run.advance).sum();
        if !advance.is_finite() || advance <= 0.0 {
            return None;
        }
        // The preview line breaker supplies monospace cell widths. Use the same
        // horizontal scale for shaped advances, offsets and the font outlines.
        let x_scale = fragment.advance / advance;
        let y_scale = font_size / SHAPING_SIZE;
        let horizontal_scale = x_scale / y_scale;
        let mut glyphs = Vec::new();
        let mut pen = 0.0;
        for visual in visual_bidi_runs(text) {
            let start = shaped.partition_point(|run| run.run.range.start < visual.range.start);
            let end = shaped.partition_point(|run| run.run.range.start < visual.range.end);
            let runs = &shaped[start..end];
            let mut append = |run: &ShapedRun| {
                for &PositionedGlyph {
                    id,
                    advance,
                    offset,
                    ..
                } in &run.glyphs
                {
                    glyphs.push(Glyph {
                        face: run.run.face,
                        id: id.value(),
                        position: Point {
                            x: (pen + offset.x) * x_scale,
                            y: fragment.baseline - offset.y * y_scale,
                        },
                    });
                    pen += advance;
                }
            };
            if visual.level.direction() == TextDirection::Rtl {
                runs.iter().rev().for_each(&mut append);
            } else {
                runs.iter().for_each(&mut append);
            }
        }
        // Layout uses advances, which exclude ink that overhangs the cells.
        let metrics = fonts
            .each_ref()
            .map(|font| font.glyph_metrics(Size::new(font_size), LocationRef::default()));
        let local_paint_bounds = glyphs
            .iter()
            .filter_map(|glyph| {
                glyph_bounds(
                    &metrics[usize::from(glyph.face.value()) - first_face],
                    GlyphId::new(glyph.id),
                    glyph.position,
                    horizontal_scale,
                )
            })
            .fold(
                Rect::new(0.0, 0.0, rect.size.width, rect.size.height),
                union_bounds,
            );
        Some(Arc::new(Self {
            glyphs: glyphs.into_boxed_slice(),
            font_size,
            first_face,
            horizontal_scale,
            layout_width: rect.size.width,
            layout_height: rect.size.height,
            local_paint_bounds,
        }))
    }

    pub(super) fn paint_bounds(&self, destination: Rect) -> Rect {
        let bounds = self.local_paint_bounds;
        let scale_x = destination.size.width / self.layout_width;
        let scale_y = destination.size.height / self.layout_height;
        Rect::new(
            destination.origin.x + bounds.origin.x * scale_x,
            destination.origin.y + bounds.origin.y * scale_y,
            bounds.size.width * scale_x,
            bounds.size.height * scale_y,
        )
    }

    pub(super) fn snapshot(&self) -> impl Iterator<Item = (u16, u32, Point)> + '_ {
        self.glyphs
            .iter()
            .map(|g| (g.face.value(), g.id, g.position))
    }

    fn visit_masks(
        &self,
        destination: Rect,
        clipped: Rect,
        surface: (u32, u32),
        mut visit: impl FnMut(u32, u32, usize, &[u8]) -> bool,
    ) -> bool {
        let first_face = self.first_face;
        let (Ok(primary), Ok(fallback)) = (
            FontRef::new(FONT_DATA[first_face]),
            FontRef::new(FONT_DATA[first_face + 1]),
        ) else {
            return false;
        };
        let scale_x = destination.size.width / self.layout_width;
        let scale_y = destination.size.height / self.layout_height;
        let outline_x = scale_x * self.horizontal_scale / scale_y;
        let size = Size::new(self.font_size * scale_y);
        let location = LocationRef::default();
        let fonts = [primary, fallback];
        let outlines = fonts.each_ref().map(|font| font.outline_glyphs());
        let metrics = fonts
            .each_ref()
            .map(|font| font.glyph_metrics(size, location));

        for glyph in &self.glyphs {
            let face = usize::from(glyph.face.value()) - first_face;
            let id = GlyphId::new(glyph.id);
            let x = destination.origin.x + glyph.position.x * scale_x;
            let y = destination.origin.y + glyph.position.y * scale_y;
            let Some(rect) = glyph_bounds(&metrics[face], id, Point { x, y }, outline_x)
                .and_then(|rect| intersection(clipped, rect))
            else {
                continue;
            };
            let Some(outline) = outlines[face].get(id) else {
                continue;
            };
            let (left, top, right, bottom) = pixel_bounds(rect, surface);
            let mut path = GlyphPath {
                commands: Vec::new(),
                x,
                y,
                scale_x: outline_x,
            };
            if outline
                .draw(DrawSettings::unhinted(size, location), &mut path)
                .is_err()
            {
                continue;
            }
            for tile_y in (top..bottom).step_by(MASK_TILE as usize) {
                for tile_x in (left..right).step_by(MASK_TILE as usize) {
                    let width = (right - tile_x).min(MASK_TILE);
                    let height = (bottom - tile_y).min(MASK_TILE);
                    let (mask, _) = Mask::new(path.commands.as_slice())
                        .size(width, height)
                        .render_offset(zeno::Vector::new(-(tile_x as f32), -(tile_y as f32)))
                        .render();
                    if visit(tile_x, tile_y, width as usize, &mask) {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub(super) fn paints_pixel(
        &self,
        destination: Rect,
        clipped: Rect,
        alpha: u8,
        surface: (u32, u32),
    ) -> bool {
        alpha != 0
            && self.visit_masks(destination, clipped, surface, |_, _, _, mask| {
                mask.iter()
                    .any(|&coverage| coverage_alpha(coverage, alpha) != 0)
            })
    }
}

fn glyph_bounds(
    metrics: &GlyphMetrics<'_>,
    id: GlyphId,
    position: Point,
    outline_x: f32,
) -> Option<Rect> {
    let bounds = metrics.bounds(id)?;
    Some(Rect::new(
        position.x + bounds.x_min * outline_x,
        position.y - bounds.y_max,
        (bounds.x_max - bounds.x_min) * outline_x,
        bounds.y_max - bounds.y_min,
    ))
}

fn union_bounds(a: Rect, b: Rect) -> Rect {
    let left = a.origin.x.min(b.origin.x);
    let top = a.origin.y.min(b.origin.y);
    let right = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
    let bottom = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
    Rect::new(left, top, right - left, bottom - top)
}

fn coverage_alpha(coverage: u8, alpha: u8) -> u8 {
    ((u16::from(coverage) * u16::from(alpha) + 127) / 255) as u8
}

impl Framebuffer {
    pub(super) fn draw_text(
        &mut self,
        destination: Rect,
        clipped: Rect,
        run: &GlyphRun,
        color: Color,
    ) {
        if color.a == 0 {
            return;
        }
        run.visit_masks(
            destination,
            clipped,
            (self.width, self.height),
            |tile_x, tile_y, width, mask| {
                for (row, coverage) in mask.chunks_exact(width).enumerate() {
                    let start = (tile_y as usize + row) * self.width as usize + tile_x as usize;
                    for (pixel, &coverage) in
                        self.pixels[start..start + width].iter_mut().zip(coverage)
                    {
                        let alpha = coverage_alpha(coverage, color.a);
                        *pixel = blend_over(*pixel, Color { a: alpha, ..color });
                    }
                }
                false
            },
        );
    }
}

struct GlyphPath {
    commands: Vec<Command>,
    x: f32,
    y: f32,
    scale_x: f32,
}

impl GlyphPath {
    fn point(&self, x: f32, y: f32) -> zeno::Point {
        zeno::Point::new(self.x + x * self.scale_x, self.y - y)
    }
}

impl OutlinePen for GlyphPath {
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
    fn document_fallback_shapes_a_glyph_absent_from_the_primary_font() {
        for (weight, primary_id) in [(500.0, 0u16), (501.0, 2)] {
            let primary = FontRef::new(FONT_DATA[usize::from(primary_id)]).unwrap();
            assert!(primary.charmap().map('😀').is_none());
            let fallback_id = primary_id + 1;
            let fallback = FontRef::new(FONT_DATA[usize::from(fallback_id)]).unwrap();
            let expected = fallback.charmap().map('😀').unwrap().to_u32();
            for value in ["A😀Я", "A😀\u{fe0f}Я"] {
                let run = GlyphRun::shape(
                    &FragmentText {
                        value: value.into(),
                        advance: 24.0,
                        baseline: 14.0,
                    },
                    Rect::new(0.0, 0.0, 24.0, 18.0),
                    16.0,
                    weight,
                )
                .unwrap();
                let ids = run
                    .snapshot()
                    .map(|(face, id, _)| (face, id))
                    .collect::<Vec<_>>();
                assert!(
                    matches!(ids.as_slice(), [(first, latin), middle @ .., (last, cyrillic)]
                    if *first == primary_id && *last == primary_id
                        && *latin != 0 && middle.contains(&(fallback_id, expected)) && *cyrillic != 0)
                );
            }
        }
    }
}
