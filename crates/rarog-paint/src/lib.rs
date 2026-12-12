use rarog_layout::{Fragment, FragmentKind, FragmentTree};
use rarog_resources::{DecodedImage, ImageResourceRef, ImageResourceStore};
use rarog_types::{Color, Point, Rect, Size};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

mod glyphs;
pub use glyphs::GlyphRun;

mod control_text;
pub use control_text::{ControlTextRasterizer, ControlTextSelection};

pub const MAX_FRAMEBUFFER_PIXELS: u64 = 67_108_864;
const FOCUS_RING_SLOTS: std::ops::Range<u8> = 6..14;

fn pixel_bounds(rect: Rect, (width, height): (u32, u32)) -> (u32, u32, u32, u32) {
    let left = rect.origin.x.floor().max(0.0) as u32;
    let top = rect.origin.y.floor().max(0.0) as u32;
    let right = (rect.origin.x + rect.size.width)
        .ceil()
        .clamp(0.0, width as f32) as u32;
    let bottom = (rect.origin.y + rect.size.height)
        .ceil()
        .clamp(0.0, height as f32) as u32;
    (left, top, right, bottom)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayItemId {
    pub source: u64,
    pub fragment: u64,
    pub slot: u8,
}

impl DisplayItemId {
    /// Resolve a current display item through the fragment identities used by paint.
    pub fn fragment_in(self, tree: &FragmentTree) -> Option<&Fragment> {
        let mut pending = vec![&tree.root];
        while let Some(fragment) = pending.pop() {
            if item_id(fragment, self.slot) == self {
                return Some(fragment);
            }
            pending.extend(fragment.children.iter().rev());
        }
        None
    }

    #[cfg(test)]
    const fn test(value: u64) -> Self {
        Self {
            source: value,
            fragment: value,
            slot: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StackingContextId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform2D {
    pub m11: f32,
    pub m12: f32,
    pub m21: f32,
    pub m22: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Transform2D {
    pub const IDENTITY: Self = Self {
        m11: 1.0,
        m12: 0.0,
        m21: 0.0,
        m22: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    pub const fn translation(tx: f32, ty: f32) -> Self {
        Self {
            tx,
            ty,
            ..Self::IDENTITY
        }
    }

    pub const fn scale(x: f32, y: f32) -> Self {
        Self {
            m11: x,
            m22: y,
            ..Self::IDENTITY
        }
    }

    pub fn is_finite(self) -> bool {
        [self.m11, self.m12, self.m21, self.m22, self.tx, self.ty]
            .into_iter()
            .all(f32::is_finite)
    }

    fn transform_point(self, point: Point) -> Point {
        Point {
            x: self.m11 * point.x + self.m21 * point.y + self.tx,
            y: self.m12 * point.x + self.m22 * point.y + self.ty,
        }
    }

    fn then(self, next: Self) -> Self {
        Self {
            m11: next.m11 * self.m11 + next.m21 * self.m12,
            m12: next.m12 * self.m11 + next.m22 * self.m12,
            m21: next.m11 * self.m21 + next.m21 * self.m22,
            m22: next.m12 * self.m21 + next.m22 * self.m22,
            tx: next.m11 * self.tx + next.m21 * self.ty + next.tx,
            ty: next.m12 * self.tx + next.m22 * self.ty + next.ty,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opacity(f32);

impl Opacity {
    pub const ONE: Self = Self(1.0);

    pub fn new(value: f32) -> Option<Self> {
        value.is_finite().then(|| Self(value.clamp(0.0, 1.0)))
    }

    pub const fn value(self) -> f32 {
        self.0
    }

    fn multiply(self, other: Self) -> Self {
        Self((self.0 * other.0).clamp(0.0, 1.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StructuralScope {
    Clip,
    Stacking,
    Transform,
    Opacity,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DisplayCommand {
    FillRect {
        rect: Rect,
        color: Color,
    },
    DrawText {
        rect: Rect,
        color: Color,
        run: Arc<GlyphRun>,
    },
    DrawImage {
        rect: Rect,
        image: ImageResourceRef,
    },
    PushClip {
        rect: Rect,
    },
    PopClip,
    PushStackingContext {
        id: StackingContextId,
    },
    PopStackingContext,
    PushTransform {
        transform: Transform2D,
    },
    PopTransform,
    PushOpacity {
        opacity: Opacity,
    },
    PopOpacity,
}

impl DisplayCommand {
    pub fn bounds(&self) -> Option<Rect> {
        match *self {
            Self::DrawText { rect, ref run, .. } => Some(run.paint_bounds(rect)),
            Self::FillRect { rect, .. }
            | Self::DrawImage { rect, .. }
            | Self::PushClip { rect } => Some(rect),
            Self::PopClip
            | Self::PushStackingContext { .. }
            | Self::PopStackingContext
            | Self::PushTransform { .. }
            | Self::PopTransform
            | Self::PushOpacity { .. }
            | Self::PopOpacity => None,
        }
    }

    fn has_finite_geometry(&self) -> bool {
        match *self {
            Self::DrawText { rect, ref run, .. } => {
                rect_is_finite(rect) && rect_is_finite(run.paint_bounds(rect))
            }
            Self::FillRect { rect, .. }
            | Self::DrawImage { rect, .. }
            | Self::PushClip { rect } => rect_is_finite(rect),
            Self::PushTransform { transform } => transform.is_finite(),
            Self::PopClip
            | Self::PushStackingContext { .. }
            | Self::PopStackingContext
            | Self::PopTransform
            | Self::PushOpacity { .. }
            | Self::PopOpacity => true,
        }
    }
}

fn rect_is_finite(rect: Rect) -> bool {
    [
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    ]
    .into_iter()
    .all(f32::is_finite)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayList {
    command_ids: Vec<DisplayItemId>,
    commands: Vec<DisplayCommand>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayListError {
    LengthMismatch { ids: usize, commands: usize },
    DuplicateIds,
    NonFiniteGeometry,
    UnbalancedStructure,
}

impl fmt::Display for DisplayListError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LengthMismatch { ids, commands } => {
                write!(
                    formatter,
                    "display list has {ids} IDs for {commands} commands"
                )
            }
            Self::DuplicateIds => formatter.write_str("display list contains duplicate item IDs"),
            Self::NonFiniteGeometry => {
                formatter.write_str("display list contains non-finite geometry")
            }
            Self::UnbalancedStructure => {
                formatter.write_str("display list structural scopes are invalid")
            }
        }
    }
}

impl std::error::Error for DisplayListError {}

impl DisplayList {
    /// Paint a two-tone focus indicator inside the target's border box.
    pub fn append_focus_ring(&mut self, fragment: &Fragment) {
        let rect = fragment.boxes.border_box;
        let thickness = 1.0_f32
            .min(rect.size.width / 4.0)
            .min(rect.size.height / 4.0);
        let mut slot = FOCUS_RING_SLOTS.start;
        for (inset, color) in [(0.0, Color::BLACK), (thickness, Color::WHITE)] {
            let x = rect.origin.x + inset;
            let y = rect.origin.y + inset;
            let width = rect.size.width - 2.0 * inset;
            let height = rect.size.height - 2.0 * inset;
            for edge in [
                Rect::new(x, y, width, thickness),
                Rect::new(x, y + height - thickness, width, thickness),
                Rect::new(x, y + thickness, thickness, height - 2.0 * thickness),
                Rect::new(
                    x + width - thickness,
                    y + thickness,
                    thickness,
                    height - 2.0 * thickness,
                ),
            ] {
                push_fill(self, item_id(fragment, slot), edge, color);
                slot += 1;
            }
        }
    }

    pub fn try_from_parts(
        command_ids: Vec<DisplayItemId>,
        commands: Vec<DisplayCommand>,
    ) -> Result<Self, DisplayListError> {
        let list = Self {
            command_ids,
            commands,
        };
        list.validate()?;
        Ok(list)
    }

    pub fn command_ids(&self) -> &[DisplayItemId] {
        &self.command_ids
    }

    pub fn commands(&self) -> &[DisplayCommand] {
        &self.commands
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    pub fn validate(&self) -> Result<(), DisplayListError> {
        if self.command_ids.len() != self.commands.len() {
            return Err(DisplayListError::LengthMismatch {
                ids: self.command_ids.len(),
                commands: self.commands.len(),
            });
        }
        if !self.has_unique_ids() {
            return Err(DisplayListError::DuplicateIds);
        }
        if self
            .commands
            .iter()
            .any(|command| !command.has_finite_geometry())
        {
            return Err(DisplayListError::NonFiniteGeometry);
        }
        if !self.has_balanced_structure() {
            return Err(DisplayListError::UnbalancedStructure);
        }
        if !self.has_finite_transformed_geometry() {
            return Err(DisplayListError::NonFiniteGeometry);
        }
        Ok(())
    }

    fn push(&mut self, id: DisplayItemId, command: DisplayCommand) {
        self.command_ids.push(id);
        self.commands.push(command);
    }

    pub fn has_unique_ids(&self) -> bool {
        self.command_ids
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len()
            == self.command_ids.len()
    }

    pub fn has_balanced_structure(&self) -> bool {
        let mut scopes = Vec::new();
        for command in &self.commands {
            if !apply_scope_command(command, &mut scopes) {
                return false;
            }
        }
        scopes.is_empty()
    }

    fn has_finite_transformed_geometry(&self) -> bool {
        let mut transforms = vec![Transform2D::IDENTITY];
        for command in &self.commands {
            match *command {
                DisplayCommand::PushTransform { transform } => {
                    let current = *transforms.last().unwrap_or(&Transform2D::IDENTITY);
                    let combined = current.then(transform);
                    if !combined.is_finite() {
                        return false;
                    }
                    transforms.push(combined);
                }
                DisplayCommand::PopTransform => {
                    if transforms.len() <= 1 {
                        return false;
                    }
                    transforms.pop();
                }
                DisplayCommand::DrawText { rect, ref run, .. } => {
                    let current = *transforms.last().unwrap_or(&Transform2D::IDENTITY);
                    let destination = transform_rect(rect, current);
                    if !rect_is_finite(destination)
                        || !rect_is_finite(run.paint_bounds(destination))
                    {
                        return false;
                    }
                }
                DisplayCommand::FillRect { rect, .. }
                | DisplayCommand::DrawImage { rect, .. }
                | DisplayCommand::PushClip { rect } => {
                    let current = *transforms.last().unwrap_or(&Transform2D::IDENTITY);
                    if !rect_is_finite(transform_rect(rect, current)) {
                        return false;
                    }
                }
                DisplayCommand::PopClip
                | DisplayCommand::PushStackingContext { .. }
                | DisplayCommand::PopStackingContext
                | DisplayCommand::PushOpacity { .. }
                | DisplayCommand::PopOpacity => {}
            }
        }
        transforms.len() == 1
    }

    pub fn snapshot(&self) -> String {
        let mut output = String::new();
        for (id, command) in self.command_ids.iter().zip(&self.commands) {
            match command {
                DisplayCommand::FillRect { rect, color } => output.push_str(&format!(
                    "{}|fill|{}|{:02x}{:02x}{:02x}{:02x}\n",
                    display_item_id_snapshot(*id),
                    rect_snapshot(*rect),
                    color.r,
                    color.g,
                    color.b,
                    color.a
                )),
                DisplayCommand::DrawText { rect, color, run } => {
                    output.push_str(&format!(
                        "{}|glyphs|{}|{:02x}{:02x}{:02x}{:02x}",
                        display_item_id_snapshot(*id),
                        rect_snapshot(*rect),
                        color.r,
                        color.g,
                        color.b,
                        color.a
                    ));
                    for (face, glyph, position) in run.snapshot() {
                        output.push_str(&format!(
                            "|{face}:{glyph}:{:.4}:{:.4}",
                            position.x, position.y
                        ));
                    }
                    output.push('\n');
                }
                DisplayCommand::DrawImage { rect, image } => output.push_str(&format!(
                    "{}|image|{}|{}:{}\n",
                    display_item_id_snapshot(*id),
                    rect_snapshot(*rect),
                    image.id().get(),
                    image.revision()
                )),
                DisplayCommand::PushClip { rect } => output.push_str(&format!(
                    "{}|push-clip|{}\n",
                    display_item_id_snapshot(*id),
                    rect_snapshot(*rect)
                )),
                DisplayCommand::PopClip => {
                    output.push_str(&format!("{}|pop-clip\n", display_item_id_snapshot(*id)))
                }
                DisplayCommand::PushStackingContext { id: context } => output.push_str(&format!(
                    "{}|push-stacking-context|{}\n",
                    display_item_id_snapshot(*id),
                    context.0
                )),
                DisplayCommand::PopStackingContext => output.push_str(&format!(
                    "{}|pop-stacking-context\n",
                    display_item_id_snapshot(*id)
                )),
                DisplayCommand::PushTransform { transform } => output.push_str(&format!(
                    "{}|push-transform|{:.4},{:.4},{:.4},{:.4},{:.4},{:.4}\n",
                    display_item_id_snapshot(*id),
                    transform.m11,
                    transform.m12,
                    transform.m21,
                    transform.m22,
                    transform.tx,
                    transform.ty
                )),
                DisplayCommand::PopTransform => output.push_str(&format!(
                    "{}|pop-transform\n",
                    display_item_id_snapshot(*id)
                )),
                DisplayCommand::PushOpacity { opacity } => output.push_str(&format!(
                    "{}|push-opacity|{:.4}\n",
                    display_item_id_snapshot(*id),
                    opacity.value()
                )),
                DisplayCommand::PopOpacity => {
                    output.push_str(&format!("{}|pop-opacity\n", display_item_id_snapshot(*id)))
                }
            }
        }
        output
    }
}

pub fn build_display_list(tree: &FragmentTree) -> DisplayList {
    build_display_list_for_fragment(&tree.root)
}

pub fn build_display_list_with_images(
    tree: &FragmentTree,
    image: impl Fn(&Fragment) -> Option<ImageResourceRef>,
) -> DisplayList {
    build_display_list_with_positioned_images(tree, |fragment| {
        Some((image(fragment)?, fragment.boxes.content_box))
    })
}

pub fn build_display_list_with_positioned_images(
    tree: &FragmentTree,
    image: impl Fn(&Fragment) -> Option<(ImageResourceRef, Rect)>,
) -> DisplayList {
    let mut list = DisplayList::default();
    collect(&tree.root, &mut list, &image);
    list
}

pub fn build_display_list_for_fragment(fragment: &Fragment) -> DisplayList {
    let mut list = DisplayList::default();
    collect(fragment, &mut list, &|_| None);
    list
}

pub fn build_display_list_for_fragments(fragments: &[Fragment]) -> DisplayList {
    let mut list = DisplayList::default();
    for fragment in fragments {
        collect(fragment, &mut list, &|_| None);
    }
    list
}

pub fn replace_display_items_for_fragments(
    list: &mut DisplayList,
    previous: &[Fragment],
    current: &[Fragment],
) -> bool {
    let previous_items = build_display_list_for_fragments(previous);
    let current_items = build_display_list_for_fragments(current);
    replace_display_items(list, &previous_items, &current_items)
}

pub fn replace_display_items_for_fragment(
    list: &mut DisplayList,
    previous: &Fragment,
    current: &Fragment,
) -> bool {
    let previous_items = build_display_list_for_fragment(previous);
    let current_items = build_display_list_for_fragment(current);
    replace_display_items(list, &previous_items, &current_items)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayRange {
    pub start: usize,
    pub end: usize,
}

impl DisplayRange {
    pub fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

impl DisplayList {
    pub fn contiguous_range_for_ids(&self, ids: &[DisplayItemId]) -> Option<DisplayRange> {
        if ids.is_empty() || ids.len() > self.command_ids.len() {
            return None;
        }
        let start = self
            .command_ids
            .windows(ids.len())
            .position(|window| window == ids)?;
        Some(DisplayRange {
            start,
            end: start + ids.len(),
        })
    }
}

fn replace_display_items(
    list: &mut DisplayList,
    previous: &DisplayList,
    current: &DisplayList,
) -> bool {
    if previous.command_ids.is_empty() {
        return current.command_ids.is_empty();
    }
    if !list.has_balanced_structure()
        || !previous.has_balanced_structure()
        || !current.has_balanced_structure()
    {
        return false;
    }

    let Some(range) = list.contiguous_range_for_ids(&previous.command_ids) else {
        return false;
    };
    if range.len() != previous.command_ids.len() {
        return false;
    }
    if list.commands[range.start..range.end] != previous.commands[..] {
        return false;
    }
    let Some(before_scopes) = scope_stack_at(&list.commands, range.start) else {
        return false;
    };
    let mut after_scopes = before_scopes.clone();
    for command in &list.commands[range.start..range.end] {
        if !apply_scope_command(command, &mut after_scopes) {
            return false;
        }
    }
    if before_scopes != after_scopes {
        return false;
    }

    let mut candidate = list.clone();
    candidate
        .command_ids
        .splice(range.start..range.end, current.command_ids.iter().copied());
    candidate
        .commands
        .splice(range.start..range.end, current.commands.iter().cloned());

    if candidate.validate().is_err() {
        return false;
    }
    *list = candidate;
    true
}

fn apply_scope_command(command: &DisplayCommand, scopes: &mut Vec<StructuralScope>) -> bool {
    match *command {
        DisplayCommand::PushClip { .. } => scopes.push(StructuralScope::Clip),
        DisplayCommand::PopClip => return scopes.pop() == Some(StructuralScope::Clip),
        DisplayCommand::PushStackingContext { .. } => scopes.push(StructuralScope::Stacking),
        DisplayCommand::PopStackingContext => {
            return scopes.pop() == Some(StructuralScope::Stacking);
        }
        DisplayCommand::PushTransform { transform } => {
            if !transform.is_finite() {
                return false;
            }
            scopes.push(StructuralScope::Transform);
        }
        DisplayCommand::PopTransform => return scopes.pop() == Some(StructuralScope::Transform),
        DisplayCommand::PushOpacity { .. } => scopes.push(StructuralScope::Opacity),
        DisplayCommand::PopOpacity => return scopes.pop() == Some(StructuralScope::Opacity),
        DisplayCommand::FillRect { .. }
        | DisplayCommand::DrawText { .. }
        | DisplayCommand::DrawImage { .. } => {}
    }
    true
}

fn scope_stack_at(commands: &[DisplayCommand], boundary: usize) -> Option<Vec<StructuralScope>> {
    if boundary > commands.len() {
        return None;
    }
    let mut scopes = Vec::new();
    for command in &commands[..boundary] {
        if !apply_scope_command(command, &mut scopes) {
            return None;
        }
    }
    Some(scopes)
}

fn collect(
    fragment: &Fragment,
    list: &mut DisplayList,
    image: &impl Fn(&Fragment) -> Option<(ImageResourceRef, Rect)>,
) {
    match fragment.kind {
        FragmentKind::Root => {}
        FragmentKind::Box => {
            if fragment.style.background.a != 0 {
                list.push(
                    item_id(fragment, 0),
                    DisplayCommand::FillRect {
                        rect: fragment.boxes.border_box,
                        color: fragment.style.background,
                    },
                );
            }
            collect_border(fragment, list);
            if let Some((reference, rect)) = image(fragment) {
                list.push(
                    item_id(fragment, 5),
                    DisplayCommand::DrawImage {
                        rect,
                        image: reference,
                    },
                );
            }
        }
        FragmentKind::Text => {
            let rect = fragment.boxes.content_box;
            if let Some(run) = fragment.text.as_ref().and_then(|text| {
                GlyphRun::shape(
                    text,
                    rect,
                    fragment.style.font_size,
                    fragment.style.font_weight,
                )
            }) {
                list.push(
                    item_id(fragment, 0),
                    DisplayCommand::DrawText {
                        rect,
                        color: fragment.style.color,
                        run,
                    },
                );
            }
        }
    }

    for child in &fragment.children {
        collect(child, list, image);
    }
}

fn collect_border(fragment: &Fragment, list: &mut DisplayList) {
    let widths = fragment.style.border_width;
    let color = fragment.style.border_color;
    if color.a == 0 {
        return;
    }

    let border = fragment.boxes.border_box;
    let x = border.origin.x;
    let y = border.origin.y;
    let width = border.size.width.max(0.0);
    let height = border.size.height.max(0.0);

    push_fill(
        list,
        item_id(fragment, 1),
        Rect::new(x, y, width, widths.top.min(height).max(0.0)),
        color,
    );
    push_fill(
        list,
        item_id(fragment, 2),
        Rect::new(
            x,
            (y + height - widths.bottom).max(y),
            width,
            widths.bottom.min(height).max(0.0),
        ),
        color,
    );
    push_fill(
        list,
        item_id(fragment, 3),
        Rect::new(x, y, widths.left.min(width).max(0.0), height),
        color,
    );
    push_fill(
        list,
        item_id(fragment, 4),
        Rect::new(
            (x + width - widths.right).max(x),
            y,
            widths.right.min(width).max(0.0),
            height,
        ),
        color,
    );
}

fn item_id(fragment: &Fragment, slot: u8) -> DisplayItemId {
    let source = fragment
        .dom_node
        .map(|node| node.index() as u64)
        .unwrap_or_else(|| (1_u64 << 63) | fragment.layout_node.index() as u64);
    DisplayItemId {
        source,
        fragment: u64::from(fragment.ordinal.index()),
        slot,
    }
}

fn display_item_id_snapshot(id: DisplayItemId) -> String {
    format!("{}:{}:{}", id.source, id.fragment, id.slot)
}

fn push_fill(list: &mut DisplayList, id: DisplayItemId, rect: Rect, color: Color) {
    if rect.size.width > 0.0 && rect.size.height > 0.0 {
        list.push(id, DisplayCommand::FillRect { rect, color });
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DamageRegion {
    pub rects: Vec<Rect>,
}

#[derive(Clone, Debug, PartialEq)]
enum EffectivePaintVisual {
    Solid(Color),
    Text {
        destination: Rect,
        color: Color,
        run: Arc<GlyphRun>,
    },
    Image {
        destination: Rect,
        image: ImageResourceRef,
        opacity: Opacity,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct EffectivePaintItem {
    ordinal: usize,
    bounds: Option<Rect>,
    visual: EffectivePaintVisual,
}

fn effective_indexed_paint(list: &DisplayList) -> BTreeMap<DisplayItemId, EffectivePaintItem> {
    let mut output = BTreeMap::new();
    visit_effective_paint(list, Point::default(), None, |id, item| {
        output.insert(id, item);
    });
    output
}

fn visit_effective_paint(
    list: &DisplayList,
    translation: Point,
    initial_clip: Option<Rect>,
    mut visit: impl FnMut(DisplayItemId, EffectivePaintItem),
) {
    let mut transforms = vec![Transform2D::IDENTITY];
    let mut clips = vec![initial_clip];
    let mut opacities = vec![Opacity::ONE];
    let mut ordinal = 0usize;

    for (id, command) in list.command_ids.iter().copied().zip(&list.commands) {
        match *command {
            DisplayCommand::FillRect { rect, color } => {
                let destination = translate_rect(
                    transform_rect(rect, *transforms.last().expect("transform state")),
                    translation,
                );
                let bounds = match *clips.last().expect("clip state") {
                    Some(clip) => intersection(destination, clip),
                    None => Some(destination),
                };
                let color = apply_opacity(color, *opacities.last().expect("opacity state"));
                visit(
                    id,
                    EffectivePaintItem {
                        ordinal,
                        bounds,
                        visual: EffectivePaintVisual::Solid(color),
                    },
                );
                ordinal = ordinal.saturating_add(1);
            }
            DisplayCommand::DrawText {
                rect,
                color,
                ref run,
            } => {
                let destination = translate_rect(
                    transform_rect(rect, *transforms.last().expect("transform state")),
                    translation,
                );
                let paint_bounds = run.paint_bounds(destination);
                let bounds = match *clips.last().expect("clip state") {
                    Some(clip) => intersection(paint_bounds, clip),
                    None => Some(paint_bounds),
                };
                let color = apply_opacity(color, *opacities.last().expect("opacity state"));
                visit(
                    id,
                    EffectivePaintItem {
                        ordinal,
                        bounds,
                        visual: EffectivePaintVisual::Text {
                            destination,
                            color,
                            run: Arc::clone(run),
                        },
                    },
                );
                ordinal = ordinal.saturating_add(1);
            }
            DisplayCommand::DrawImage { rect, image } => {
                let destination = translate_rect(
                    transform_rect(rect, *transforms.last().expect("transform state")),
                    translation,
                );
                let bounds = match *clips.last().expect("clip state") {
                    Some(clip) => intersection(destination, clip),
                    None => Some(destination),
                };
                visit(
                    id,
                    EffectivePaintItem {
                        ordinal,
                        bounds,
                        visual: EffectivePaintVisual::Image {
                            destination,
                            image,
                            opacity: *opacities.last().expect("opacity state"),
                        },
                    },
                );
                ordinal = ordinal.saturating_add(1);
            }
            DisplayCommand::PushClip { rect } => {
                let rect = translate_rect(
                    transform_rect(rect, *transforms.last().expect("transform state")),
                    translation,
                );
                let clip = match *clips.last().expect("clip state") {
                    Some(current) => {
                        Some(intersection(current, rect).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)))
                    }
                    None => Some(rect),
                };
                clips.push(clip);
            }
            DisplayCommand::PopClip => {
                if clips.len() > 1 {
                    clips.pop();
                }
            }
            DisplayCommand::PushStackingContext { .. } | DisplayCommand::PopStackingContext => {}
            DisplayCommand::PushTransform { transform } => {
                let current = *transforms.last().expect("transform state");
                transforms.push(current.then(transform));
            }
            DisplayCommand::PopTransform => {
                if transforms.len() > 1 {
                    transforms.pop();
                }
            }
            DisplayCommand::PushOpacity { opacity } => {
                let current = *opacities.last().expect("opacity state");
                opacities.push(current.multiply(opacity));
            }
            DisplayCommand::PopOpacity => {
                if opacities.len() > 1 {
                    opacities.pop();
                }
            }
        }
    }
}

impl DamageRegion {
    pub fn translated(&self, translation: Point) -> Self {
        Self {
            rects: self
                .rects
                .iter()
                .copied()
                .map(|rect| translate_rect(rect, translation))
                .collect(),
        }
    }

    pub fn between(previous: Option<&DisplayList>, current: &DisplayList) -> Self {
        let current_items = effective_indexed_paint(current);
        let mut damage = Self::default();
        let mut seen = BTreeSet::new();
        let Some(previous) = previous else {
            for bounds in current_items.values().filter_map(|item| item.bounds) {
                damage.push_unique(bounds, &mut seen);
            }
            return damage;
        };

        let previous_items = effective_indexed_paint(previous);
        let ids = previous_items
            .keys()
            .chain(current_items.keys())
            .copied()
            .collect::<BTreeSet<_>>();

        for id in ids {
            let before = previous_items.get(&id);
            let after = current_items.get(&id);
            if before == after {
                continue;
            }
            if let Some(bounds) = before.and_then(|item| item.bounds) {
                damage.push_unique(bounds, &mut seen);
            }
            if let Some(bounds) = after.and_then(|item| item.bounds) {
                damage.push_unique(bounds, &mut seen);
            }
        }

        damage
    }

    fn push_unique(&mut self, rect: Rect, seen: &mut BTreeSet<(u32, u32, u32, u32)>) {
        if rect.size.width <= 0.0 || rect.size.height <= 0.0 {
            return;
        }
        let key = (
            canonical_float_bits(rect.origin.x),
            canonical_float_bits(rect.origin.y),
            canonical_float_bits(rect.size.width),
            canonical_float_bits(rect.size.height),
        );
        if seen.insert(key) {
            self.rects.push(rect);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageResourceRefresh {
    pub updated_commands: usize,
    pub damage: DamageRegion,
}

impl DisplayList {
    pub fn refresh_image_resource(&mut self, reference: ImageResourceRef) -> ImageResourceRefresh {
        let effective = effective_indexed_paint(self);
        let mut damage = DamageRegion::default();
        let mut seen = BTreeSet::new();
        let mut updated_commands = 0usize;

        for (id, command) in self
            .command_ids
            .iter()
            .copied()
            .zip(self.commands.iter_mut())
        {
            let DisplayCommand::DrawImage { image, .. } = command else {
                continue;
            };
            if image.id() != reference.id() || image.revision() >= reference.revision() {
                continue;
            }
            *image = reference;
            updated_commands = updated_commands.saturating_add(1);
            if let Some(bounds) = effective.get(&id).and_then(|item| item.bounds) {
                damage.push_unique(bounds, &mut seen);
            }
        }

        ImageResourceRefresh {
            updated_commands,
            damage,
        }
    }
}

fn translate_rect(rect: Rect, translation: Point) -> Rect {
    Rect::new(
        rect.origin.x + translation.x,
        rect.origin.y + translation.y,
        rect.size.width,
        rect.size.height,
    )
}

fn canonical_float_bits(value: f32) -> u32 {
    if value == 0.0 { 0 } else { value.to_bits() }
}

fn transform_rect(rect: Rect, transform: Transform2D) -> Rect {
    let corners = [
        rect.origin,
        Point {
            x: rect.origin.x + rect.size.width,
            y: rect.origin.y,
        },
        Point {
            x: rect.origin.x,
            y: rect.origin.y + rect.size.height,
        },
        Point {
            x: rect.origin.x + rect.size.width,
            y: rect.origin.y + rect.size.height,
        },
    ];
    let transformed = corners.map(|point| transform.transform_point(point));
    let min_x = transformed
        .iter()
        .map(|point| point.x)
        .fold(f32::INFINITY, f32::min);
    let min_y = transformed
        .iter()
        .map(|point| point.y)
        .fold(f32::INFINITY, f32::min);
    let max_x = transformed
        .iter()
        .map(|point| point.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = transformed
        .iter()
        .map(|point| point.y)
        .fold(f32::NEG_INFINITY, f32::max);
    Rect::new(
        min_x,
        min_y,
        (max_x - min_x).max(0.0),
        (max_y - min_y).max(0.0),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramebufferError {
    NonFiniteSize,
    DimensionsTooLarge,
    PixelCountOverflow,
    PixelLimitExceeded { pixels: u64, limit: u64 },
}

impl fmt::Display for FramebufferError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteSize => formatter.write_str("framebuffer size must be finite"),
            Self::DimensionsTooLarge => formatter.write_str("framebuffer dimensions exceed u32"),
            Self::PixelCountOverflow => formatter.write_str("framebuffer pixel count overflow"),
            Self::PixelLimitExceeded { pixels, limit } => {
                write!(
                    formatter,
                    "framebuffer requires {pixels} pixels; limit is {limit}"
                )
            }
        }
    }
}

impl std::error::Error for FramebufferError {}

#[derive(Clone, Debug)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pixels: Vec<Color>,
}

impl Framebuffer {
    #[cfg(test)]
    fn new(size: Size, background: Color) -> Self {
        Self::try_new(size, background).expect("test framebuffer dimensions are valid")
    }

    pub fn try_new(size: Size, background: Color) -> Result<Self, FramebufferError> {
        if !size.width.is_finite() || !size.height.is_finite() {
            return Err(FramebufferError::NonFiniteSize);
        }

        let width = size.width.max(1.0).round();
        let height = size.height.max(1.0).round();
        if width > u32::MAX as f32 || height > u32::MAX as f32 {
            return Err(FramebufferError::DimensionsTooLarge);
        }

        let width = width as u32;
        let height = height as u32;
        let pixels = u64::from(width)
            .checked_mul(u64::from(height))
            .ok_or(FramebufferError::PixelCountOverflow)?;
        if pixels > MAX_FRAMEBUFFER_PIXELS {
            return Err(FramebufferError::PixelLimitExceeded {
                pixels,
                limit: MAX_FRAMEBUFFER_PIXELS,
            });
        }
        let length = usize::try_from(pixels).map_err(|_| FramebufferError::PixelCountOverflow)?;

        Ok(Self {
            width,
            height,
            pixels: vec![background; length],
        })
    }

    pub fn rasterize(&mut self, list: &DisplayList) {
        self.rasterize_internal(list, None, Point::default());
    }

    pub fn rasterize_with_images(&mut self, list: &DisplayList, images: &ImageResourceStore) {
        self.rasterize_internal(list, Some(images), Point::default());
    }

    pub fn rasterize_with_translation(&mut self, list: &DisplayList, translation: Point) {
        self.rasterize_internal(list, None, translation);
    }

    pub fn rasterize_with_images_and_translation(
        &mut self,
        list: &DisplayList,
        images: &ImageResourceStore,
        translation: Point,
    ) {
        self.rasterize_internal(list, Some(images), translation);
    }

    fn rasterize_internal(
        &mut self,
        list: &DisplayList,
        images: Option<&ImageResourceStore>,
        translation: Point,
    ) {
        let framebuffer_clip = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        self.rasterize_clipped_internal(list, images, framebuffer_clip, translation);
    }

    fn rasterize_clipped_internal(
        &mut self,
        list: &DisplayList,
        images: Option<&ImageResourceStore>,
        initial_clip: Rect,
        translation: Point,
    ) {
        let framebuffer = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        let framebuffer_clip =
            intersection(framebuffer, initial_clip).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
        visit_effective_paint(list, translation, Some(framebuffer_clip), |_, item| {
            let Some(clipped) = item.bounds else {
                return;
            };
            match item.visual {
                EffectivePaintVisual::Solid(color) => self.fill_rect(clipped, color),
                EffectivePaintVisual::Text {
                    destination,
                    color,
                    run,
                } => {
                    self.draw_text(destination, clipped, &run, color);
                }
                EffectivePaintVisual::Image {
                    destination,
                    image,
                    opacity,
                } => {
                    if let Some(decoded) = images.and_then(|store| store.image(image)) {
                        self.draw_image(destination, clipped, decoded, opacity);
                    }
                }
            }
        });
    }

    /// Return the topmost content item that contributed color at this framebuffer point.
    pub fn painted_item_at(
        &self,
        list: &DisplayList,
        images: &ImageResourceStore,
        translation: Point,
        point: Point,
    ) -> Option<DisplayItemId> {
        if !(point.x >= 0.0
            && point.x < self.width as f32
            && point.y >= 0.0
            && point.y < self.height as f32)
        {
            return None;
        }
        let x = point.x as u32;
        let y = point.y as u32;
        let clip = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        let mut hit = None;
        visit_effective_paint(list, translation, Some(clip), |id, item| {
            if FOCUS_RING_SLOTS.contains(&id.slot) {
                return;
            }
            let Some(bounds) = item.bounds else {
                return;
            };
            let (x0, y0, x1, y1) = self.pixel_bounds(bounds);
            if !(x0..x1).contains(&x) || !(y0..y1).contains(&y) {
                return;
            }
            let paints_pixel = match item.visual {
                EffectivePaintVisual::Solid(color) => color.a != 0,
                EffectivePaintVisual::Text {
                    destination,
                    color,
                    run,
                } => intersection(bounds, Rect::new(x as f32, y as f32, 1.0, 1.0)).is_some_and(
                    |pixel| {
                        run.paints_pixel(destination, pixel, color.a, (self.width, self.height))
                    },
                ),
                EffectivePaintVisual::Image {
                    destination,
                    image,
                    opacity,
                } => images
                    .image(image)
                    .and_then(|image| sample_image_pixel(destination, image, x, y))
                    .is_some_and(|color| apply_opacity(color, opacity).a != 0),
            };
            if paints_pixel {
                hit = Some(id);
            }
        });
        hit
    }

    pub fn rasterize_damage(
        &mut self,
        list: &DisplayList,
        damage: &DamageRegion,
        background: Color,
    ) {
        self.rasterize_damage_internal(list, damage, background, None, Point::default());
    }

    pub fn rasterize_damage_with_images(
        &mut self,
        list: &DisplayList,
        damage: &DamageRegion,
        background: Color,
        images: &ImageResourceStore,
    ) {
        self.rasterize_damage_internal(list, damage, background, Some(images), Point::default());
    }

    pub fn rasterize_damage_with_translation(
        &mut self,
        list: &DisplayList,
        damage: &DamageRegion,
        background: Color,
        translation: Point,
    ) {
        self.rasterize_damage_internal(list, damage, background, None, translation);
    }

    pub fn rasterize_damage_with_images_and_translation(
        &mut self,
        list: &DisplayList,
        damage: &DamageRegion,
        background: Color,
        images: &ImageResourceStore,
        translation: Point,
    ) {
        self.rasterize_damage_internal(list, damage, background, Some(images), translation);
    }

    fn rasterize_damage_internal(
        &mut self,
        list: &DisplayList,
        damage: &DamageRegion,
        background: Color,
        images: Option<&ImageResourceStore>,
        translation: Point,
    ) {
        let framebuffer = Rect::new(0.0, 0.0, self.width as f32, self.height as f32);
        for damaged in &damage.rects {
            let Some(damaged) = intersection(*damaged, framebuffer) else {
                continue;
            };
            self.clear_rect(damaged, background);
            self.rasterize_clipped_internal(list, images, damaged, translation);
        }
    }

    fn pixel_bounds(&self, rect: Rect) -> (u32, u32, u32, u32) {
        pixel_bounds(rect, (self.width, self.height))
    }

    fn draw_image(
        &mut self,
        destination: Rect,
        clipped: Rect,
        image: &DecodedImage,
        opacity: Opacity,
    ) {
        if destination.size.width <= 0.0 || destination.size.height <= 0.0 {
            return;
        }
        let (x0, y0, x1, y1) = self.pixel_bounds(clipped);
        for y in y0..y1 {
            for x in x0..x1 {
                let Some(color) = sample_image_pixel(destination, image, x, y) else {
                    continue;
                };
                let color = apply_opacity(color, opacity);
                let index = (y * self.width + x) as usize;
                self.pixels[index] = blend_over(self.pixels[index], color);
            }
        }
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        let (x0, y0, x1, y1) = self.pixel_bounds(rect);
        for y in y0..y1 {
            for x in x0..x1 {
                let index = (y * self.width + x) as usize;
                self.pixels[index] = blend_over(self.pixels[index], color);
            }
        }
    }

    fn clear_rect(&mut self, rect: Rect, color: Color) {
        let (x0, y0, x1, y1) = self.pixel_bounds(rect);
        for y in y0..y1 {
            for x in x0..x1 {
                self.pixels[(y * self.width + x) as usize] = color;
            }
        }
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut output = Vec::with_capacity(self.pixels.len().saturating_mul(4));
        for pixel in &self.pixels {
            output.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
        }
        output
    }

    pub fn stable_hash64(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        hash = fnv1a(hash, &self.width.to_le_bytes());
        hash = fnv1a(hash, &self.height.to_le_bytes());
        for pixel in &self.pixels {
            hash = fnv1a(hash, &[pixel.r, pixel.g, pixel.b, pixel.a]);
        }
        hash
    }

    pub fn to_ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        for pixel in &self.pixels {
            out.extend_from_slice(&[pixel.r, pixel.g, pixel.b]);
        }
        out
    }
}

fn sample_image_pixel(destination: Rect, image: &DecodedImage, x: u32, y: u32) -> Option<Color> {
    let normalized_x =
        ((x as f32 + 0.5 - destination.origin.x) / destination.size.width).clamp(0.0, 1.0);
    let normalized_y =
        ((y as f32 + 0.5 - destination.origin.y) / destination.size.height).clamp(0.0, 1.0);
    let source_x = ((normalized_x * image.width() as f32).floor() as u32).min(image.width() - 1);
    let source_y = ((normalized_y * image.height() as f32).floor() as u32).min(image.height() - 1);
    image.pixel(source_x, source_y)
}

fn apply_opacity(color: Color, opacity: Opacity) -> Color {
    let alpha = (f32::from(color.a) * opacity.value())
        .round()
        .clamp(0.0, 255.0) as u8;
    Color { a: alpha, ..color }
}

fn blend_over(destination: Color, source: Color) -> Color {
    if source.a == 0 {
        return destination;
    }
    if source.a == u8::MAX {
        return source;
    }
    let source_alpha = u32::from(source.a);
    let destination_alpha = u32::from(destination.a);
    let inverse = 255 - source_alpha;
    let output_alpha = source_alpha + (destination_alpha * inverse + 127) / 255;
    if output_alpha == 0 {
        return Color::TRANSPARENT;
    }
    let channel = |source_channel: u8, destination_channel: u8| -> u8 {
        let source_premultiplied = u32::from(source_channel) * source_alpha;
        let destination_premultiplied =
            (u32::from(destination_channel) * destination_alpha * inverse + 127) / 255;
        ((source_premultiplied + destination_premultiplied + output_alpha / 2) / output_alpha)
            .min(255) as u8
    };
    Color {
        r: channel(source.r, destination.r),
        g: channel(source.g, destination.g),
        b: channel(source.b, destination.b),
        a: output_alpha.min(255) as u8,
    }
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.origin.x.max(b.origin.x);
    let y0 = a.origin.y.max(b.origin.y);
    let x1 = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let y1 = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn rect_snapshot(rect: Rect) -> String {
    format!(
        "{:.1},{:.1},{:.1},{:.1}",
        rect.origin.x, rect.origin.y, rect.size.width, rect.size.height
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single_fill(id: u64, rect: Rect, color: Color) -> DisplayList {
        DisplayList {
            command_ids: vec![DisplayItemId::test(id)],
            commands: vec![DisplayCommand::FillRect { rect, color }],
        }
    }

    #[test]
    fn decoded_image_command_rasterizes_nearest_neighbor_pixels() {
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let green = Color {
            r: 0,
            g: 255,
            b: 0,
            a: 255,
        };
        let blue = Color {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        };
        let mut images = ImageResourceStore::default();
        let id = images.reserve().unwrap();
        let image = DecodedImage::try_new(2, 2, vec![red, green, blue, Color::WHITE]).unwrap();
        let image = images.resolve(id, image).unwrap();
        let list = DisplayList::try_from_parts(
            vec![DisplayItemId::test(1)],
            vec![DisplayCommand::DrawImage {
                rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                image,
            }],
        )
        .unwrap();
        let mut framebuffer = Framebuffer::new(
            Size {
                width: 4.0,
                height: 4.0,
            },
            Color::TRANSPARENT,
        );
        framebuffer.rasterize_with_images(&list, &images);

        assert_eq!(framebuffer.pixels[0], red);
        assert_eq!(framebuffer.pixels[3], green);
        assert_eq!(framebuffer.pixels[12], blue);
        assert_eq!(framebuffer.pixels[15], Color::WHITE);
        assert!(list.snapshot().contains("|image|0.0,0.0,4.0,4.0|1:1"));
    }

    #[test]
    fn painted_item_lookup_replays_pixel_coverage_and_paint_order() {
        use DisplayCommand::*;

        let mut images = ImageResourceStore::default();
        let id = images.reserve().unwrap();
        let green = Color::rgb(0, 255, 0);
        let red = Color::rgb(255, 0, 0);
        let image = images
            .resolve(
                id,
                DecodedImage::try_new(4, 1, vec![Color::TRANSPARENT, green, green, green]).unwrap(),
            )
            .unwrap();
        let list = DisplayList::try_from_parts(
            (0..10).map(DisplayItemId::test).collect(),
            vec![
                FillRect {
                    rect: Rect::new(0.0, 0.0, 8.0, 8.0),
                    color: Color::WHITE,
                },
                PushTransform {
                    transform: Transform2D::translation(2.0, 1.0),
                },
                PushClip {
                    rect: Rect::new(0.0, 0.0, 2.0, 1.0),
                },
                DrawImage {
                    rect: Rect::new(0.0, 0.0, 4.0, 1.0),
                    image,
                },
                PopClip,
                PopTransform,
                FillRect {
                    rect: Rect::new(4.0, 1.0, 1.0, 1.0),
                    color: red,
                },
                PushOpacity {
                    opacity: Opacity::new(0.0).unwrap(),
                },
                FillRect {
                    rect: Rect::new(0.0, 0.0, 8.0, 8.0),
                    color: Color::BLACK,
                },
                PopOpacity,
            ],
        )
        .unwrap();
        let mut framebuffer = Framebuffer::new(
            Size {
                width: 8.0,
                height: 8.0,
            },
            Color::TRANSPARENT,
        );
        let translation = Point { x: 1.0, y: 1.0 };
        framebuffer.rasterize_with_images_and_translation(&list, &images, translation);
        for (x, color, expected) in [
            (3, Color::WHITE, 0),
            (4, green, 3),
            (5, red, 6),
            (6, Color::WHITE, 0),
        ] {
            assert_eq!(framebuffer.pixels[16 + x], color);
            assert_eq!(
                framebuffer.painted_item_at(
                    &list,
                    &images,
                    translation,
                    Point {
                        x: x as f32 + 0.25,
                        y: 2.25
                    }
                ),
                Some(DisplayItemId::test(expected))
            );
        }
        assert_eq!(
            framebuffer.painted_item_at(&list, &images, translation, Point { x: 0.0, y: 2.0 }),
            None
        );
        assert_eq!(
            framebuffer.painted_item_at(&list, &images, translation, Point { x: 8.0, y: 2.0 }),
            None
        );
    }

    #[test]
    fn pending_image_revision_paints_nothing_until_ready_refresh() {
        let mut images = ImageResourceStore::default();
        let id = images.reserve().unwrap();
        let pending = images.revision_ref(id).unwrap();
        let mut list = DisplayList::try_from_parts(
            vec![DisplayItemId::test(1)],
            vec![DisplayCommand::DrawImage {
                rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                image: pending,
            }],
        )
        .unwrap();
        let mut framebuffer = Framebuffer::new(
            Size {
                width: 2.0,
                height: 2.0,
            },
            Color::TRANSPARENT,
        );
        framebuffer.rasterize_with_images(&list, &images);
        let blank_hash = framebuffer.stable_hash64();

        let ready = images
            .resolve(id, DecodedImage::try_new(1, 1, vec![Color::WHITE]).unwrap())
            .unwrap();
        let refresh = list.refresh_image_resource(ready);
        assert_eq!(refresh.updated_commands, 1);
        assert_eq!(refresh.damage.rects, vec![Rect::new(0.0, 0.0, 2.0, 2.0)]);

        framebuffer.rasterize_damage_with_images(
            &list,
            &refresh.damage,
            Color::TRANSPARENT,
            &images,
        );
        assert_ne!(framebuffer.stable_hash64(), blank_hash);
        assert!(
            framebuffer
                .pixels
                .iter()
                .all(|pixel| *pixel == Color::WHITE)
        );
    }

    #[test]
    fn refresh_image_resource_updates_matching_commands_and_reports_damage() {
        let mut images = ImageResourceStore::default();
        let id = images.reserve().unwrap();
        let first = images
            .resolve(id, DecodedImage::try_new(1, 1, vec![Color::BLACK]).unwrap())
            .unwrap();
        let second = images
            .replace_ready(id, DecodedImage::try_new(1, 1, vec![Color::WHITE]).unwrap())
            .unwrap();
        let mut list = DisplayList::try_from_parts(
            vec![DisplayItemId::test(1), DisplayItemId::test(2)],
            vec![
                DisplayCommand::DrawImage {
                    rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                    image: first,
                },
                DisplayCommand::DrawImage {
                    rect: Rect::new(4.0, 0.0, 2.0, 2.0),
                    image: first,
                },
            ],
        )
        .unwrap();

        let refresh = list.refresh_image_resource(second);
        assert_eq!(refresh.updated_commands, 2);
        assert_eq!(
            refresh.damage.rects,
            vec![Rect::new(0.0, 0.0, 2.0, 2.0), Rect::new(4.0, 0.0, 2.0, 2.0)]
        );
        assert!(list.commands().iter().all(
            |command| matches!(command, DisplayCommand::DrawImage { image, .. } if *image == second)
        ));
    }

    #[test]
    fn refresh_image_resource_ignores_stale_or_unrelated_revisions() {
        let mut images = ImageResourceStore::default();
        let first_id = images.reserve().unwrap();
        let first = images
            .resolve(
                first_id,
                DecodedImage::try_new(1, 1, vec![Color::BLACK]).unwrap(),
            )
            .unwrap();
        let second = images
            .replace_ready(
                first_id,
                DecodedImage::try_new(1, 1, vec![Color::WHITE]).unwrap(),
            )
            .unwrap();
        let other_id = images.reserve().unwrap();
        let other = images
            .resolve(
                other_id,
                DecodedImage::try_new(1, 1, vec![Color::BLACK]).unwrap(),
            )
            .unwrap();
        let mut list = DisplayList::try_from_parts(
            vec![DisplayItemId::test(1)],
            vec![DisplayCommand::DrawImage {
                rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                image: second,
            }],
        )
        .unwrap();

        let stale = list.refresh_image_resource(first);
        assert_eq!(stale, ImageResourceRefresh::default());
        let unrelated = list.refresh_image_resource(other);
        assert_eq!(unrelated, ImageResourceRefresh::default());
        assert!(matches!(
            list.commands()[0],
            DisplayCommand::DrawImage { image, .. } if image == second
        ));
    }

    #[test]
    fn image_revision_change_participates_in_damage_and_matches_full_raster() {
        let mut images = ImageResourceStore::default();
        let id = images.reserve().unwrap();
        let first = images
            .resolve(id, DecodedImage::try_new(1, 1, vec![Color::BLACK]).unwrap())
            .unwrap();
        let before = DisplayList::try_from_parts(
            vec![DisplayItemId::test(1)],
            vec![DisplayCommand::DrawImage {
                rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                image: first,
            }],
        )
        .unwrap();
        let mut incremental = Framebuffer::new(
            Size {
                width: 2.0,
                height: 2.0,
            },
            Color::TRANSPARENT,
        );
        incremental.rasterize_with_images(&before, &images);

        let second = images
            .replace_ready(id, DecodedImage::try_new(1, 1, vec![Color::WHITE]).unwrap())
            .unwrap();
        let after = DisplayList::try_from_parts(
            vec![DisplayItemId::test(1)],
            vec![DisplayCommand::DrawImage {
                rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                image: second,
            }],
        )
        .unwrap();
        let damage = DamageRegion::between(Some(&before), &after);
        assert_eq!(damage.rects, vec![Rect::new(0.0, 0.0, 2.0, 2.0)]);
        incremental.rasterize_damage_with_images(&after, &damage, Color::TRANSPARENT, &images);

        let mut full = Framebuffer::new(
            Size {
                width: 2.0,
                height: 2.0,
            },
            Color::TRANSPARENT,
        );
        full.rasterize_with_images(&after, &images);
        assert_eq!(incremental.stable_hash64(), full.stable_hash64());
    }

    #[test]
    fn damage_translation_projects_document_rects_into_viewport_space() {
        let damage = DamageRegion {
            rects: vec![Rect::new(10.0, 20.0, 30.0, 40.0)],
        };

        assert_eq!(
            damage.translated(Point { x: -3.0, y: -5.0 }).rects,
            vec![Rect::new(7.0, 15.0, 30.0, 40.0)]
        );
        assert_eq!(damage.rects, vec![Rect::new(10.0, 20.0, 30.0, 40.0)]);
    }

    #[test]
    fn viewport_translation_applies_after_local_display_transforms() {
        let list = DisplayList::try_from_parts(
            vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
            ],
            vec![
                DisplayCommand::PushTransform {
                    transform: Transform2D::scale(2.0, 2.0),
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(1.0, 1.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::PopTransform,
            ],
        )
        .unwrap();
        let mut framebuffer = Framebuffer::new(
            Size {
                width: 4.0,
                height: 5.0,
            },
            Color::TRANSPARENT,
        );

        framebuffer.rasterize_with_translation(&list, Point { x: -1.0, y: 0.0 });

        let pixel = |x: u32, y: u32| framebuffer.pixels[(y * framebuffer.width + x) as usize];
        assert_eq!(pixel(0, 2), Color::TRANSPARENT);
        assert_eq!(pixel(1, 2), Color::BLACK);
        assert_eq!(pixel(2, 2), Color::BLACK);
        assert_eq!(pixel(3, 2), Color::TRANSPARENT);
        assert_eq!(pixel(1, 3), Color::BLACK);
        assert_eq!(pixel(2, 3), Color::BLACK);
    }

    #[test]
    fn transform_and_opacity_scopes_are_balanced_and_rasterized() {
        let mut list = DisplayList::default();
        list.push(
            DisplayItemId::test(1),
            DisplayCommand::PushStackingContext {
                id: StackingContextId(7),
            },
        );
        list.push(
            DisplayItemId::test(2),
            DisplayCommand::PushClip {
                rect: Rect::new(0.0, 0.0, 6.0, 4.0),
            },
        );
        list.push(
            DisplayItemId::test(3),
            DisplayCommand::PushTransform {
                transform: Transform2D::translation(2.0, 1.0),
            },
        );
        list.push(
            DisplayItemId::test(4),
            DisplayCommand::PushOpacity {
                opacity: Opacity::new(0.5).unwrap(),
            },
        );
        list.push(
            DisplayItemId::test(5),
            DisplayCommand::FillRect {
                rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                color: Color::BLACK,
            },
        );
        list.push(DisplayItemId::test(6), DisplayCommand::PopOpacity);
        list.push(DisplayItemId::test(7), DisplayCommand::PopTransform);
        list.push(DisplayItemId::test(8), DisplayCommand::PopClip);
        list.push(DisplayItemId::test(9), DisplayCommand::PopStackingContext);

        assert!(list.has_balanced_structure());
        assert!(list.snapshot().contains("push-transform"));
        assert!(list.snapshot().contains("push-opacity|0.5000"));

        let mut framebuffer = Framebuffer::new(
            Size {
                width: 6.0,
                height: 4.0,
            },
            Color::WHITE,
        );
        framebuffer.rasterize(&list);
        assert_eq!(framebuffer.pixels[8], Color::rgb(127, 127, 127));
        assert_eq!(framebuffer.pixels[0], Color::WHITE);
    }

    #[test]
    fn non_finite_transform_is_structurally_invalid() {
        let list = DisplayList {
            command_ids: vec![DisplayItemId::test(1), DisplayItemId::test(2)],
            commands: vec![
                DisplayCommand::PushTransform {
                    transform: Transform2D::translation(f32::NAN, 0.0),
                },
                DisplayCommand::PopTransform,
            ],
        };
        assert!(!list.has_balanced_structure());
    }

    #[test]
    fn structural_damage_ignores_unchanged_paint_outside_changed_transform_scope() {
        let make = |translation: f32| DisplayList {
            command_ids: vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
                DisplayItemId::test(4),
            ],
            commands: vec![
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                    color: Color::BLACK,
                },
                DisplayCommand::PushTransform {
                    transform: Transform2D::translation(translation, 0.0),
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(10.0, 0.0, 2.0, 2.0),
                    color: Color::rgb(255, 0, 0),
                },
                DisplayCommand::PopTransform,
            ],
        };
        let before = make(0.0);
        let after = make(4.0);
        let damage = DamageRegion::between(Some(&before), &after);

        assert!(!damage.rects.contains(&Rect::new(0.0, 0.0, 2.0, 2.0)));
        assert!(damage.rects.contains(&Rect::new(10.0, 0.0, 2.0, 2.0)));
        assert!(damage.rects.contains(&Rect::new(14.0, 0.0, 2.0, 2.0)));
        assert_eq!(damage.rects.len(), 2);
    }

    #[test]
    fn structural_damage_tracks_effective_opacity_changes() {
        let make = |opacity: f32| DisplayList {
            command_ids: vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
            ],
            commands: vec![
                DisplayCommand::PushOpacity {
                    opacity: Opacity::new(opacity).unwrap(),
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(3.0, 2.0, 4.0, 5.0),
                    color: Color::BLACK,
                },
                DisplayCommand::PopOpacity,
            ],
        };
        let damage = DamageRegion::between(Some(&make(0.25)), &make(0.75));

        assert_eq!(damage.rects, vec![Rect::new(3.0, 2.0, 4.0, 5.0)]);
    }

    #[test]
    fn damage_dedup_preserves_first_seen_order_and_zero_equivalence() {
        let first = DisplayCommand::FillRect {
            rect: Rect::new(-0.0, 1.0, 2.0, 2.0),
            color: Color::BLACK,
        };
        let second = DisplayCommand::FillRect {
            rect: Rect::new(0.0, 1.0, 2.0, 2.0),
            color: Color::BLACK,
        };
        let current = DisplayList::try_from_parts(
            vec![DisplayItemId::test(1), DisplayItemId::test(2)],
            vec![first, second],
        )
        .unwrap();

        let damage = DamageRegion::between(None, &current);
        assert_eq!(damage.rects, vec![Rect::new(-0.0, 1.0, 2.0, 2.0)]);
    }

    #[test]
    fn structural_damage_tracks_paint_order_changes() {
        let a = DisplayCommand::FillRect {
            rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            color: Color::BLACK,
        };
        let b = DisplayCommand::FillRect {
            rect: Rect::new(2.0, 0.0, 4.0, 4.0),
            color: Color::rgb(255, 0, 0),
        };
        let before = DisplayList {
            command_ids: vec![DisplayItemId::test(1), DisplayItemId::test(2)],
            commands: vec![a.clone(), b.clone()],
        };
        let after = DisplayList {
            command_ids: vec![DisplayItemId::test(2), DisplayItemId::test(1)],
            commands: vec![b, a],
        };
        let damage = DamageRegion::between(Some(&before), &after);

        assert!(damage.rects.contains(&Rect::new(0.0, 0.0, 4.0, 4.0)));
        assert!(damage.rects.contains(&Rect::new(2.0, 0.0, 4.0, 4.0)));
    }

    #[test]
    fn structural_damage_uses_transformed_paint_bounds() {
        let make = |translation: f32| DisplayList {
            command_ids: vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
            ],
            commands: vec![
                DisplayCommand::PushTransform {
                    transform: Transform2D::translation(translation, 0.0),
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                    color: Color::BLACK,
                },
                DisplayCommand::PopTransform,
            ],
        };
        let before = make(0.0);
        let after = make(10.0);
        let damage = DamageRegion::between(Some(&before), &after);
        assert!(damage.rects.contains(&Rect::new(0.0, 0.0, 2.0, 2.0)));
        assert!(damage.rects.contains(&Rect::new(10.0, 0.0, 2.0, 2.0)));
    }

    #[test]
    fn retained_patch_requires_exact_previous_commands() {
        let mut list = single_fill(1, Rect::new(0.0, 0.0, 2.0, 2.0), Color::BLACK);
        let previous = single_fill(1, Rect::new(1.0, 0.0, 2.0, 2.0), Color::BLACK);
        let current = single_fill(1, Rect::new(2.0, 0.0, 2.0, 2.0), Color::BLACK);
        assert!(!replace_display_items(&mut list, &previous, &current));
    }

    #[test]
    fn retained_fragment_patch_is_safe_inside_stacking_and_clip_scopes() {
        let stacking = DisplayItemId {
            source: 9,
            fragment: 0,
            slot: 10,
        };
        let clip = DisplayItemId {
            source: 9,
            fragment: 0,
            slot: 11,
        };
        let first = DisplayItemId {
            source: 42,
            fragment: 0,
            slot: 0,
        };
        let second = DisplayItemId {
            source: 42,
            fragment: 1,
            slot: 0,
        };
        let pop_clip = DisplayItemId {
            source: 9,
            fragment: 0,
            slot: 12,
        };
        let pop_stacking = DisplayItemId {
            source: 9,
            fragment: 0,
            slot: 13,
        };
        let first_command = DisplayCommand::FillRect {
            rect: Rect::new(0.0, 0.0, 2.0, 2.0),
            color: Color::BLACK,
        };
        let second_command = DisplayCommand::FillRect {
            rect: Rect::new(2.0, 0.0, 2.0, 2.0),
            color: Color::BLACK,
        };
        let mut list = DisplayList {
            command_ids: vec![stacking, clip, first, second, pop_clip, pop_stacking],
            commands: vec![
                DisplayCommand::PushStackingContext {
                    id: StackingContextId(9),
                },
                DisplayCommand::PushClip {
                    rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                },
                first_command.clone(),
                second_command.clone(),
                DisplayCommand::PopClip,
                DisplayCommand::PopStackingContext,
            ],
        };
        let previous = DisplayList {
            command_ids: vec![second],
            commands: vec![second_command],
        };
        let replacement = DisplayCommand::FillRect {
            rect: Rect::new(3.0, 0.0, 2.0, 2.0),
            color: Color::BLACK,
        };
        let current = DisplayList {
            command_ids: vec![second],
            commands: vec![replacement.clone()],
        };

        assert!(replace_display_items(&mut list, &previous, &current));
        assert_eq!(list.commands[2], first_command);
        assert_eq!(list.commands[3], replacement);
        assert!(list.has_balanced_structure());
    }

    #[test]
    fn structural_damage_replay_is_clipped_to_damage_rect() {
        let list = DisplayList {
            command_ids: vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
                DisplayItemId::test(4),
                DisplayItemId::test(5),
                DisplayItemId::test(6),
                DisplayItemId::test(7),
            ],
            commands: vec![
                DisplayCommand::PushTransform {
                    transform: Transform2D::translation(2.0, 0.0),
                },
                DisplayCommand::PushClip {
                    rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                },
                DisplayCommand::PushOpacity {
                    opacity: Opacity::ONE,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                    color: Color::rgb(255, 0, 0),
                },
                DisplayCommand::PopOpacity,
                DisplayCommand::PopClip,
                DisplayCommand::PopTransform,
            ],
        };
        let mut framebuffer = Framebuffer::new(
            Size {
                width: 8.0,
                height: 4.0,
            },
            Color::BLACK,
        );
        let damage = DamageRegion {
            rects: vec![Rect::new(2.0, 0.0, 2.0, 2.0)],
        };

        framebuffer.rasterize_damage(&list, &damage, Color::WHITE);

        assert_eq!(framebuffer.pixels[0], Color::BLACK);
        assert_eq!(framebuffer.pixels[2], Color::rgb(255, 0, 0));
        assert_eq!(framebuffer.pixels[3], Color::rgb(255, 0, 0));
        assert_eq!(framebuffer.pixels[4], Color::BLACK);
        assert_eq!(framebuffer.pixels[10], Color::rgb(255, 0, 0));
        assert_eq!(framebuffer.pixels[18], Color::BLACK);
        assert_eq!(framebuffer.pixels[20], Color::BLACK);
    }

    #[test]
    fn structural_damage_incremental_replay_matches_full_raster() {
        let make = |translation: f32| DisplayList {
            command_ids: vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
                DisplayItemId::test(4),
                DisplayItemId::test(5),
            ],
            commands: vec![
                DisplayCommand::PushTransform {
                    transform: Transform2D::translation(translation, 0.0),
                },
                DisplayCommand::PushOpacity {
                    opacity: Opacity::new(0.5).unwrap(),
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                    color: Color::BLACK,
                },
                DisplayCommand::PopOpacity,
                DisplayCommand::PopTransform,
            ],
        };
        let before = make(0.0);
        let after = make(3.0);
        let damage = DamageRegion::between(Some(&before), &after);
        let size = Size {
            width: 8.0,
            height: 4.0,
        };

        let mut incremental = Framebuffer::new(size, Color::WHITE);
        incremental.rasterize(&before);
        incremental.rasterize_damage(&after, &damage, Color::WHITE);

        let mut full = Framebuffer::new(size, Color::WHITE);
        full.rasterize(&after);

        assert_eq!(incremental.pixels, full.pixels);
    }

    #[test]
    fn damage_clear_overwrites_with_transparent_background() {
        let size = Size {
            width: 2.0,
            height: 2.0,
        };
        let mut framebuffer = Framebuffer::new(size, Color::BLACK);
        let damage = DamageRegion {
            rects: vec![Rect::new(0.0, 0.0, 1.0, 1.0)],
        };
        framebuffer.rasterize_damage(&DisplayList::default(), &damage, Color::TRANSPARENT);

        assert_eq!(framebuffer.pixels[0], Color::TRANSPARENT);
        assert_eq!(framebuffer.pixels[1], Color::BLACK);
    }

    #[test]
    fn damage_tracks_changed_display_items() {
        let before = single_fill(1, Rect::new(0.0, 0.0, 10.0, 10.0), Color::BLACK);
        let after = single_fill(1, Rect::new(5.0, 0.0, 10.0, 10.0), Color::BLACK);
        let damage = DamageRegion::between(Some(&before), &after);

        assert_eq!(damage.rects.len(), 2);
        assert!(damage.rects.contains(&Rect::new(0.0, 0.0, 10.0, 10.0)));
        assert!(damage.rects.contains(&Rect::new(5.0, 0.0, 10.0, 10.0)));
    }

    #[test]
    fn unchanged_display_list_has_no_damage() {
        let list = single_fill(1, Rect::new(0.0, 0.0, 10.0, 10.0), Color::BLACK);
        assert!(DamageRegion::between(Some(&list), &list).rects.is_empty());
    }

    #[test]
    fn retained_range_requires_exact_contiguous_ids() {
        let list = DisplayList {
            command_ids: vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
            ],
            commands: vec![
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(1.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(2.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
            ],
        };
        assert_eq!(
            list.contiguous_range_for_ids(&[DisplayItemId::test(2), DisplayItemId::test(3)]),
            Some(DisplayRange { start: 1, end: 3 })
        );
        assert_eq!(
            list.contiguous_range_for_ids(&[DisplayItemId::test(1), DisplayItemId::test(3)]),
            None
        );
    }

    #[test]
    fn retained_patch_rejects_noncontiguous_previous_items() {
        let mut list = DisplayList {
            command_ids: vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
            ],
            commands: vec![
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(1.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(2.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
            ],
        };
        let previous = DisplayList {
            command_ids: vec![DisplayItemId::test(1), DisplayItemId::test(3)],
            commands: vec![list.commands[0].clone(), list.commands[2].clone()],
        };
        let current = previous.clone();
        assert!(!replace_display_items(&mut list, &previous, &current));
    }

    #[test]
    fn retained_patch_failure_is_atomic() {
        let mut list = DisplayList {
            command_ids: vec![DisplayItemId::test(1), DisplayItemId::test(2)],
            commands: vec![
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(1.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
            ],
        };
        let original = list.clone();
        let previous = DisplayList {
            command_ids: vec![DisplayItemId::test(1)],
            commands: vec![list.commands[0].clone()],
        };
        let current = DisplayList {
            command_ids: vec![DisplayItemId::test(2)],
            commands: vec![DisplayCommand::FillRect {
                rect: Rect::new(0.0, 0.0, 2.0, 1.0),
                color: Color::BLACK,
            }],
        };

        assert!(!replace_display_items(&mut list, &previous, &current));
        assert_eq!(list, original);
    }

    #[test]
    fn retained_patch_preserves_balanced_structural_scopes() {
        let mut list = DisplayList::default();
        list.push(
            DisplayItemId::test(1),
            DisplayCommand::PushStackingContext {
                id: StackingContextId(1),
            },
        );
        list.push(
            DisplayItemId::test(2),
            DisplayCommand::FillRect {
                rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                color: Color::BLACK,
            },
        );
        list.push(DisplayItemId::test(3), DisplayCommand::PopStackingContext);

        let previous = list.clone();
        let mut current = previous.clone();
        current.commands[1] = DisplayCommand::FillRect {
            rect: Rect::new(0.0, 0.0, 3.0, 2.0),
            color: Color::BLACK,
        };
        assert!(replace_display_items(&mut list, &previous, &current));
        assert!(list.has_balanced_structure());
        assert_eq!(list, current);
    }

    #[test]
    fn retained_display_patch_preserves_unrelated_items() {
        let first = single_fill(1, Rect::new(0.0, 0.0, 4.0, 4.0), Color::BLACK);
        let middle = single_fill(2, Rect::new(4.0, 0.0, 4.0, 4.0), Color::BLACK);
        let last = single_fill(3, Rect::new(8.0, 0.0, 4.0, 4.0), Color::BLACK);
        let mut list = DisplayList {
            command_ids: vec![
                first.command_ids[0],
                middle.command_ids[0],
                last.command_ids[0],
            ],
            commands: vec![
                first.commands[0].clone(),
                middle.commands[0].clone(),
                last.commands[0].clone(),
            ],
        };
        let replacement = single_fill(2, Rect::new(5.0, 0.0, 4.0, 4.0), Color::BLACK);

        assert!(replace_display_items(&mut list, &middle, &replacement));
        assert_eq!(
            list.command_ids,
            vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3)
            ]
        );
        assert_eq!(list.commands[0], first.commands[0]);
        assert_eq!(list.commands[2], last.commands[0]);
        assert_eq!(list.commands[1], replacement.commands[0]);
    }

    #[test]
    fn damage_raster_matches_full_raster() {
        let before = DisplayList {
            command_ids: vec![DisplayItemId::test(1), DisplayItemId::test(2)],
            commands: vec![
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(4.0, 0.0, 4.0, 4.0),
                    color: Color::rgb(10, 20, 30),
                },
            ],
        };
        let after = DisplayList {
            command_ids: before.command_ids.clone(),
            commands: vec![
                before.commands[0].clone(),
                DisplayCommand::FillRect {
                    rect: Rect::new(5.0, 0.0, 3.0, 4.0),
                    color: Color::rgb(30, 20, 10),
                },
            ],
        };
        let damage = DamageRegion::between(Some(&before), &after);
        let size = Size {
            width: 8.0,
            height: 4.0,
        };
        let mut incremental = Framebuffer::new(size, Color::WHITE);
        incremental.rasterize(&before);
        incremental.rasterize_damage(&after, &damage, Color::WHITE);
        let mut full = Framebuffer::new(size, Color::WHITE);
        full.rasterize(&after);

        assert_eq!(incremental.stable_hash64(), full.stable_hash64());
    }

    #[test]
    fn framebuffer_rejects_unbounded_allocations() {
        let result = Framebuffer::try_new(
            Size {
                width: 100_000.0,
                height: 100_000.0,
            },
            Color::WHITE,
        );
        assert!(matches!(
            result,
            Err(FramebufferError::PixelLimitExceeded { .. })
        ));
    }

    #[test]
    fn cumulative_transform_overflow_is_rejected_before_paint() {
        let list = DisplayList::try_from_parts(
            vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
                DisplayItemId::test(4),
                DisplayItemId::test(5),
            ],
            vec![
                DisplayCommand::PushTransform {
                    transform: Transform2D::scale(f32::MAX, 1.0),
                },
                DisplayCommand::PushTransform {
                    transform: Transform2D::scale(2.0, 1.0),
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::PopTransform,
                DisplayCommand::PopTransform,
            ],
        );

        assert_eq!(list, Err(DisplayListError::NonFiniteGeometry));
    }

    #[test]
    fn finite_matrix_with_overflowing_transformed_rect_is_rejected() {
        let list = DisplayList::try_from_parts(
            vec![
                DisplayItemId::test(1),
                DisplayItemId::test(2),
                DisplayItemId::test(3),
            ],
            vec![
                DisplayCommand::PushTransform {
                    transform: Transform2D::scale(2.0, 1.0),
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(f32::MAX, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::PopTransform,
            ],
        );

        assert_eq!(list, Err(DisplayListError::NonFiniteGeometry));
    }

    #[test]
    fn nested_transform_order_follows_display_list_push_order() {
        let rect = Rect::new(1.0, 1.0, 2.0, 2.0);
        let transform = Transform2D::IDENTITY
            .then(Transform2D::translation(10.0, 0.0))
            .then(Transform2D::scale(2.0, 3.0));
        let transformed = transform_rect(rect, transform);
        assert_eq!(transformed, Rect::new(22.0, 3.0, 4.0, 6.0));
    }

    #[test]
    fn framebuffer_exports_tightly_packed_rgba8() {
        let color = Color {
            r: 1,
            g: 2,
            b: 3,
            a: 4,
        };
        let framebuffer = Framebuffer::new(
            Size {
                width: 2.0,
                height: 1.0,
            },
            color,
        );

        assert_eq!(framebuffer.to_rgba8(), vec![1, 2, 3, 4, 1, 2, 3, 4]);
    }

    #[test]
    fn framebuffer_hash_is_stable() {
        let list = single_fill(1, Rect::new(0.0, 0.0, 2.0, 2.0), Color::BLACK);
        let mut framebuffer = Framebuffer::new(
            Size {
                width: 4.0,
                height: 4.0,
            },
            Color::WHITE,
        );
        framebuffer.rasterize(&list);

        assert_eq!(framebuffer.stable_hash64(), framebuffer.stable_hash64());
    }
}

#[cfg(test)]
mod display_identity_hardening_tests {
    use super::*;

    #[test]
    fn fragment_component_prevents_multi_fragment_collisions() {
        let first = DisplayItemId {
            source: 7,
            fragment: 10,
            slot: 0,
        };
        let second = DisplayItemId {
            source: 7,
            fragment: 11,
            slot: 0,
        };
        assert_ne!(first, second);
    }

    #[test]
    fn duplicate_ids_are_detectable() {
        let id = DisplayItemId {
            source: 1,
            fragment: 2,
            slot: 3,
        };
        let list = DisplayList {
            command_ids: vec![id, id],
            commands: vec![
                DisplayCommand::FillRect {
                    rect: Rect::new(0.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect: Rect::new(1.0, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                },
            ],
        };
        assert!(!list.has_unique_ids());
    }
    #[test]
    fn malformed_external_display_lists_are_rejected_without_panicking() {
        let id = DisplayItemId {
            source: 1,
            fragment: 2,
            slot: 0,
        };
        let command = DisplayCommand::FillRect {
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            color: Color::BLACK,
        };

        assert_eq!(
            DisplayList::try_from_parts(vec![id], vec![command.clone(), command.clone()]),
            Err(DisplayListError::LengthMismatch {
                ids: 1,
                commands: 2
            })
        );
        assert_eq!(
            DisplayList::try_from_parts(vec![id, id], vec![command.clone(), command]),
            Err(DisplayListError::DuplicateIds)
        );
        assert_eq!(
            DisplayList::try_from_parts(vec![id], vec![DisplayCommand::PopClip],),
            Err(DisplayListError::UnbalancedStructure)
        );

        assert_eq!(
            DisplayList::try_from_parts(
                vec![id],
                vec![DisplayCommand::FillRect {
                    rect: Rect::new(f32::NAN, 0.0, 1.0, 1.0),
                    color: Color::BLACK,
                }],
            ),
            Err(DisplayListError::NonFiniteGeometry)
        );
        assert_eq!(
            DisplayList::try_from_parts(
                vec![id, DisplayItemId::test(2)],
                vec![
                    DisplayCommand::PushTransform {
                        transform: Transform2D::translation(f32::INFINITY, 0.0),
                    },
                    DisplayCommand::PopTransform,
                ],
            ),
            Err(DisplayListError::NonFiniteGeometry)
        );
    }

    #[test]
    fn nested_clip_commands_constrain_rasterization() {
        let mut list = DisplayList::default();
        list.push(
            DisplayItemId::test(1),
            DisplayCommand::PushClip {
                rect: Rect::new(1.0, 1.0, 4.0, 4.0),
            },
        );
        list.push(
            DisplayItemId::test(2),
            DisplayCommand::FillRect {
                rect: Rect::new(0.0, 0.0, 8.0, 8.0),
                color: Color::BLACK,
            },
        );
        list.push(
            DisplayItemId::test(3),
            DisplayCommand::PushClip {
                rect: Rect::new(3.0, 0.0, 4.0, 4.0),
            },
        );
        list.push(
            DisplayItemId::test(4),
            DisplayCommand::FillRect {
                rect: Rect::new(0.0, 0.0, 8.0, 8.0),
                color: Color::rgb(255, 0, 0),
            },
        );
        list.push(DisplayItemId::test(5), DisplayCommand::PopClip);
        list.push(DisplayItemId::test(6), DisplayCommand::PopClip);

        let mut framebuffer = Framebuffer::new(
            Size {
                width: 8.0,
                height: 8.0,
            },
            Color::WHITE,
        );
        framebuffer.rasterize(&list);

        assert_eq!(framebuffer.pixels[(2 * 8 + 2) as usize], Color::BLACK);
        assert_eq!(
            framebuffer.pixels[(2 * 8 + 3) as usize],
            Color::rgb(255, 0, 0)
        );
        assert_eq!(framebuffer.pixels[0], Color::WHITE);
        assert_eq!(framebuffer.pixels[(6 * 8 + 6) as usize], Color::WHITE);
    }

    #[test]
    fn clip_display_commands_have_deterministic_snapshots() {
        let mut list = DisplayList::default();
        list.push(
            DisplayItemId::test(7),
            DisplayCommand::PushClip {
                rect: Rect::new(1.0, 2.0, 3.0, 4.0),
            },
        );
        list.push(DisplayItemId::test(8), DisplayCommand::PopClip);
        assert_eq!(
            list.snapshot(),
            "7:7:0|push-clip|1.0,2.0,3.0,4.0\n8:8:0|pop-clip\n"
        );
    }

    #[test]
    fn damage_raster_with_clips_matches_full_raster() {
        let mut previous = DisplayList::default();
        previous.push(
            DisplayItemId::test(1),
            DisplayCommand::PushClip {
                rect: Rect::new(1.0, 1.0, 4.0, 4.0),
            },
        );
        previous.push(
            DisplayItemId::test(2),
            DisplayCommand::FillRect {
                rect: Rect::new(0.0, 0.0, 8.0, 8.0),
                color: Color::BLACK,
            },
        );
        previous.push(DisplayItemId::test(3), DisplayCommand::PopClip);

        let mut current = previous.clone();
        current.commands[1] = DisplayCommand::FillRect {
            rect: Rect::new(0.0, 0.0, 8.0, 8.0),
            color: Color::rgb(0, 255, 0),
        };
        let damage = DamageRegion::between(Some(&previous), &current);

        let mut incremental = Framebuffer::new(
            Size {
                width: 8.0,
                height: 8.0,
            },
            Color::WHITE,
        );
        incremental.rasterize(&previous);
        incremental.rasterize_damage(&current, &damage, Color::WHITE);

        let mut full = Framebuffer::new(
            Size {
                width: 8.0,
                height: 8.0,
            },
            Color::WHITE,
        );
        full.rasterize(&current);
        assert_eq!(incremental.pixels, full.pixels);
    }

    #[test]
    fn stacking_context_commands_have_deterministic_snapshots() {
        let mut list = DisplayList::default();
        list.push(
            DisplayItemId::test(20),
            DisplayCommand::PushStackingContext {
                id: StackingContextId(42),
            },
        );
        list.push(DisplayItemId::test(21), DisplayCommand::PopStackingContext);

        assert_eq!(
            list.snapshot(),
            "20:20:0|push-stacking-context|42\n21:21:0|pop-stacking-context\n"
        );
        assert!(list.has_balanced_structure());
    }

    #[test]
    fn structural_scopes_must_be_properly_nested() {
        let mut valid = DisplayList::default();
        valid.push(
            DisplayItemId::test(1),
            DisplayCommand::PushStackingContext {
                id: StackingContextId(1),
            },
        );
        valid.push(
            DisplayItemId::test(2),
            DisplayCommand::PushClip {
                rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            },
        );
        valid.push(DisplayItemId::test(3), DisplayCommand::PopClip);
        valid.push(DisplayItemId::test(4), DisplayCommand::PopStackingContext);
        assert!(valid.has_balanced_structure());

        let mut invalid = valid.clone();
        invalid.commands.swap(2, 3);
        assert!(!invalid.has_balanced_structure());
    }

    #[test]
    fn stacking_context_boundaries_preserve_current_raster_output() {
        let rect = Rect::new(1.0, 1.0, 3.0, 3.0);
        let mut plain = DisplayList::default();
        plain.push(
            DisplayItemId::test(1),
            DisplayCommand::FillRect {
                rect,
                color: Color::BLACK,
            },
        );

        let mut stacked = DisplayList::default();
        stacked.push(
            DisplayItemId::test(2),
            DisplayCommand::PushStackingContext {
                id: StackingContextId(9),
            },
        );
        stacked.push(
            DisplayItemId::test(3),
            DisplayCommand::FillRect {
                rect,
                color: Color::BLACK,
            },
        );
        stacked.push(DisplayItemId::test(4), DisplayCommand::PopStackingContext);

        let size = Size {
            width: 6.0,
            height: 6.0,
        };
        let mut plain_fb = Framebuffer::new(size, Color::WHITE);
        plain_fb.rasterize(&plain);
        let mut stacked_fb = Framebuffer::new(size, Color::WHITE);
        stacked_fb.rasterize(&stacked);
        assert_eq!(plain_fb.pixels, stacked_fb.pixels);
    }

    #[test]
    fn damage_raster_with_stacking_contexts_matches_full_raster() {
        let mut previous = DisplayList::default();
        previous.push(
            DisplayItemId::test(1),
            DisplayCommand::PushStackingContext {
                id: StackingContextId(1),
            },
        );
        previous.push(
            DisplayItemId::test(2),
            DisplayCommand::FillRect {
                rect: Rect::new(1.0, 1.0, 4.0, 4.0),
                color: Color::BLACK,
            },
        );
        previous.push(DisplayItemId::test(3), DisplayCommand::PopStackingContext);

        let mut current = previous.clone();
        current.commands[1] = DisplayCommand::FillRect {
            rect: Rect::new(1.0, 1.0, 4.0, 4.0),
            color: Color::rgb(0, 0, 255),
        };
        let damage = DamageRegion::between(Some(&previous), &current);

        let size = Size {
            width: 6.0,
            height: 6.0,
        };
        let mut incremental = Framebuffer::new(size, Color::WHITE);
        incremental.rasterize(&previous);
        incremental.rasterize_damage(&current, &damage, Color::WHITE);
        let mut full = Framebuffer::new(size, Color::WHITE);
        full.rasterize(&current);
        assert_eq!(incremental.pixels, full.pixels);
    }
}
