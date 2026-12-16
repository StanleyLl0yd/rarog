mod accessibility;
mod accessibility_platform;
mod embedder;
mod event_loop;
pub use accessibility_platform::*;
pub use embedder::*;
pub use event_loop::*;

use rarog_compositor::{
    DisplayListRevision, FrameCause, FrameDecision, FramePlanner, FramePlannerError, SurfaceSize,
};
use rarog_css::{ComputedStyle, DirtyFlags, InvalidationSet, StyleSet, computed_style};
use rarog_dom::{Document, MutationError, MutationKind, NodeId, NodeKind};
use rarog_layout::{
    Fragment, LayoutNode, LayoutOutput, build_layout_tree, build_layout_tree_with_images,
    fragment_flow_start_index, fragment_for_dom, fragments_for_dom, layout_document_with_styles,
    refresh_layout_subtrees, refresh_text_nodes, relayout_fragment_flow, relayout_fragment_subtree,
    relayout_tree,
};
use rarog_paint::{
    ControlTextRasterizer, ControlTextSelection, DamageRegion, DisplayCommand, DisplayList,
    DisplayListError, Framebuffer, FramebufferError, build_display_list,
    build_display_list_with_positioned_images, replace_display_items_for_fragment,
    replace_display_items_for_fragments,
};
use rarog_resources::{
    DecodedImage, ImageDecodeOutcome, ImageDecodeQueue, ImageDecodeQueueError,
    ImageDecodeRequestId, ImageDecodeReservation, ImageDecodeWork, ImageResourceId,
    ImageResourceRef, ImageResourceStore,
};
use rarog_types::{Color, Point, Size};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    pub viewport: Size,
    pub background: Color,
}

pub const DEFAULT_MAX_RENDER_SOURCE_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_MAX_DOM_NODES: usize = 65_536;
pub const DEFAULT_MAX_DOM_DEPTH: usize = 512;
pub const DEFAULT_MAX_TEXT_SCALARS: usize = 4_000_000;
pub const DEFAULT_MAX_CSS_RULES: usize = 100_000;
pub const DEFAULT_MAX_FRAGMENTS: usize = 131_072;
pub const DEFAULT_MAX_DISPLAY_COMMANDS: usize = 524_288;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderLimits {
    pub max_document_source_bytes: usize,
    pub max_dom_nodes: usize,
    pub max_dom_depth: usize,
    pub max_text_scalars: usize,
    pub max_css_rules: usize,
    pub max_fragments: usize,
    pub max_display_commands: usize,
}

impl Default for RenderLimits {
    fn default() -> Self {
        Self {
            max_document_source_bytes: DEFAULT_MAX_RENDER_SOURCE_BYTES,
            max_dom_nodes: DEFAULT_MAX_DOM_NODES,
            max_dom_depth: DEFAULT_MAX_DOM_DEPTH,
            max_text_scalars: DEFAULT_MAX_TEXT_SCALARS,
            max_css_rules: DEFAULT_MAX_CSS_RULES,
            max_fragments: DEFAULT_MAX_FRAGMENTS,
            max_display_commands: DEFAULT_MAX_DISPLAY_COMMANDS,
        }
    }
}

impl RenderLimits {
    pub fn is_valid(self) -> bool {
        self.max_document_source_bytes > 0
            && self.max_dom_nodes > 0
            && self.max_dom_depth > 0
            && self.max_text_scalars > 0
            && self.max_css_rules > 0
            && self.max_fragments > 0
            && self.max_display_commands > 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
    InvalidViewportSize,
    InvalidRenderLimits,
    DocumentSourceLimitExceeded { bytes: usize, limit: usize },
    DomNodeLimitExceeded { nodes: usize, limit: usize },
    DomDepthLimitExceeded { depth: usize, limit: usize },
    TextScalarLimitExceeded { scalars: usize, limit: usize },
    CssRuleLimitExceeded { rules: usize, limit: usize },
    FragmentLimitExceeded { fragments: usize, limit: usize },
    DisplayCommandLimitExceeded { commands: usize, limit: usize },
    DisplayListRevisionExhausted,
    InvalidViewportTranslation,
    ControlFont(&'static str),
    ImageDecode(ImageDecodeQueueError),
    DisplayList(DisplayListError),
    Framebuffer(FramebufferError),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidViewportSize => {
                formatter.write_str("viewport dimensions must be finite and non-negative")
            }
            Self::InvalidRenderLimits => formatter.write_str("render limits must be non-zero"),
            Self::DocumentSourceLimitExceeded { bytes, limit } => write!(
                formatter,
                "document source requires {bytes} bytes; limit is {limit}"
            ),
            Self::DomNodeLimitExceeded { nodes, limit } => write!(
                formatter,
                "document contains {nodes} nodes; limit is {limit}"
            ),
            Self::DomDepthLimitExceeded { depth, limit } => {
                write!(formatter, "document depth is {depth}; limit is {limit}")
            }
            Self::TextScalarLimitExceeded { scalars, limit } => write!(
                formatter,
                "document contains {scalars} text scalars; limit is {limit}"
            ),
            Self::CssRuleLimitExceeded { rules, limit } => write!(
                formatter,
                "document contains {rules} CSS rules; limit is {limit}"
            ),
            Self::FragmentLimitExceeded { fragments, limit } => write!(
                formatter,
                "layout produced {fragments} fragments; limit is {limit}"
            ),
            Self::DisplayCommandLimitExceeded { commands, limit } => write!(
                formatter,
                "paint produced {commands} display commands; limit is {limit}"
            ),
            Self::DisplayListRevisionExhausted => {
                formatter.write_str("display-list revision space exhausted")
            }
            Self::InvalidViewportTranslation => {
                formatter.write_str("viewport translation must be finite")
            }
            Self::ControlFont(error) => write!(formatter, "bundled control font: {error}"),
            Self::ImageDecode(error) => write!(formatter, "{error}"),
            Self::DisplayList(error) => write!(formatter, "{error}"),
            Self::Framebuffer(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<DisplayListError> for RenderError {
    fn from(error: DisplayListError) -> Self {
        Self::DisplayList(error)
    }
}

impl From<FramebufferError> for RenderError {
    fn from(error: FramebufferError) -> Self {
        Self::Framebuffer(error)
    }
}

impl From<ImageDecodeQueueError> for RenderError {
    fn from(error: ImageDecodeQueueError) -> Self {
        Self::ImageDecode(error)
    }
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            viewport: Size {
                width: 1024.0,
                height: 768.0,
            },
            background: Color::WHITE,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderTimings {
    pub parse: Duration,
    pub style: Duration,
    pub layout_tree: Duration,
    pub fragment: Duration,
    pub paint_list: Duration,
    pub raster: Duration,
    pub total: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderCounters {
    pub dom_nodes: usize,
    pub layout_nodes: usize,
    pub fragments: usize,
    pub display_commands: usize,
    pub damage_rects: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderObservability {
    pub timings: RenderTimings,
    pub counters: RenderCounters,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageDecodeCompletion {
    pub reference: Option<ImageResourceRef>,
    pub visual_change_pending: bool,
}

pub struct RenderOutput {
    pub document: Document,
    pub styles: StyleSet,
    pub layout: LayoutOutput,
    pub display_list: DisplayList,
    pub damage: DamageRegion,
    pub framebuffer: Framebuffer,
    pub observability: RenderObservability,
}

impl RenderOutput {
    pub fn deterministic_signature_hash(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        hash = fnv1a(hash, self.document.snapshot().as_bytes());
        hash = fnv1a(hash, self.styles.snapshot().as_bytes());
        hash = fnv1a(hash, self.layout.tree.style_snapshot().as_bytes());
        hash = fnv1a(hash, self.layout.tree.snapshot().as_bytes());
        hash = fnv1a(hash, self.layout.fragments.snapshot().as_bytes());
        hash = fnv1a(hash, self.display_list.snapshot().as_bytes());
        fnv1a(hash, &self.framebuffer.stable_hash64().to_le_bytes())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirtyState {
    entries: BTreeMap<NodeId, DirtyFlags>,
    through_generation: u64,
}

impl DirtyState {
    pub fn clean_at(generation: u64) -> Self {
        Self {
            entries: BTreeMap::new(),
            through_generation: generation,
        }
    }

    pub fn through_generation(&self) -> u64 {
        self.through_generation
    }

    pub fn entries(&self) -> &BTreeMap<NodeId, DirtyFlags> {
        &self.entries
    }

    pub fn is_clean(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn capture(&mut self, document: &Document, styles: &StyleSet) {
        let delta = InvalidationSet::from_document_since_with_styles(
            document,
            self.through_generation,
            styles,
        );
        for (node, flags) in delta.entries {
            let current = self.entries.entry(node).or_default();
            current.style |= flags.style;
            current.layout |= flags.layout;
            current.paint |= flags.paint;
        }
        self.through_generation = delta.through_generation;
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncrementalMode {
    Unchanged,
    PaintOnlyReuse,
    SubtreeRelayout,
    FlowRelayout,
    GeometryRelayout,
    FullRebuild,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IncrementalReport {
    pub mode: IncrementalMode,
    pub from_generation: u64,
    pub through_generation: u64,
    pub dirty_nodes: usize,
    pub patched_nodes: usize,
    pub retained_display_list: bool,
    pub styles_rebuilt: bool,
    pub elapsed: Duration,
}

pub struct DocumentEditor<'a> {
    document: &'a mut Document,
}

impl DocumentEditor<'_> {
    pub fn create_node(&mut self, kind: NodeKind) -> Result<NodeId, MutationError> {
        self.document.create_node(kind)
    }

    pub fn append_new(&mut self, parent: NodeId, kind: NodeKind) -> Result<NodeId, MutationError> {
        self.document.append_new(parent, kind)
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), MutationError> {
        self.document.append_child(parent, child)
    }

    pub fn detach(&mut self, child: NodeId) -> Result<(), MutationError> {
        self.document.detach(child)
    }

    pub fn set_attribute(
        &mut self,
        node: NodeId,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<(), MutationError> {
        self.document.set_attribute(node, name, value)
    }

    pub fn remove_attribute(
        &mut self,
        node: NodeId,
        name: &str,
    ) -> Result<Option<String>, MutationError> {
        self.document.remove_attribute(node, name)
    }

    pub fn set_text(
        &mut self,
        node: NodeId,
        value: impl Into<String>,
    ) -> Result<(), MutationError> {
        self.document.set_text(node, value)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FormTextPaint {
    node: NodeId,
    value: String,
    selection: Option<ControlTextSelection>,
    horizontal_offset: Option<i32>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct ControlPresentation {
    form_text: Option<FormTextPaint>,
    focus: Option<NodeId>,
}

fn focus_box(fragment: &rarog_layout::Fragment) -> bool {
    let rect = fragment.boxes.border_box;
    fragment.kind == rarog_layout::FragmentKind::Box
        && rect.size.width > 0.0
        && rect.size.height > 0.0
        && rect.origin.x + rect.size.width > 0.0
        && rect.origin.y + rect.size.height > 0.0
}

fn focused_fragment(
    tree: &rarog_layout::FragmentTree,
    node: NodeId,
) -> Option<&rarog_layout::Fragment> {
    rarog_layout::fragments_for_dom(tree, node)
        .into_iter()
        .find(|fragment| focus_box(fragment))
}

pub struct RenderSession {
    options: RenderOptions,
    limits: RenderLimits,
    accessibility: accessibility::EngineAccessibilityState,
    document: Document,
    styles: StyleSet,
    layout: LayoutOutput,
    display_list: DisplayList,
    display_list_revision: DisplayListRevision,
    damage: DamageRegion,
    framebuffer: Framebuffer,
    viewport_translation: Point,
    image_resources: ImageResourceStore,
    image_decodes: ImageDecodeQueue,
    linked_stylesheets: BTreeMap<NodeId, String>,
    document_images: BTreeMap<NodeId, ImageResourceRef>,
    controls: ControlPresentation,
    form_text_rasterizer: Option<ControlTextRasterizer>,
    form_text_image: Option<ImageResourceId>,
    pending_image_refreshes: BTreeMap<ImageResourceId, ImageResourceRef>,
    dirty: DirtyState,
    observability: RenderObservability,
}

impl RenderSession {
    pub fn new(source: &str, options: RenderOptions) -> Result<Self, RenderError> {
        Self::new_with_limits(source, options, RenderLimits::default())
    }

    pub fn new_with_limits(
        source: &str,
        options: RenderOptions,
        limits: RenderLimits,
    ) -> Result<Self, RenderError> {
        let mut output = render_html_with_limits(source, options, limits)?;
        let generation = output.document.generation();
        output.document.prune_mutations_through(generation);
        let accessibility = accessibility::EngineAccessibilityState::new(
            &output.document,
            &output.layout.fragments,
        );
        Ok(Self {
            options,
            limits,
            accessibility,
            document: output.document,
            styles: output.styles,
            layout: output.layout,
            display_list: output.display_list,
            display_list_revision: DisplayListRevision::new(1),
            damage: output.damage,
            framebuffer: output.framebuffer,
            viewport_translation: Point::default(),
            image_resources: ImageResourceStore::default(),
            image_decodes: ImageDecodeQueue::default(),
            linked_stylesheets: BTreeMap::new(),
            document_images: BTreeMap::new(),
            controls: ControlPresentation::default(),
            form_text_rasterizer: None,
            form_text_image: None,
            pending_image_refreshes: BTreeMap::new(),
            dirty: DirtyState::clean_at(generation),
            observability: output.observability,
        })
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn document_mut(&mut self) -> DocumentEditor<'_> {
        DocumentEditor {
            document: &mut self.document,
        }
    }

    pub fn styles(&self) -> &StyleSet {
        &self.styles
    }

    pub fn layout(&self) -> &LayoutOutput {
        &self.layout
    }

    pub fn display_list(&self) -> &DisplayList {
        &self.display_list
    }

    pub fn damage(&self) -> &DamageRegion {
        &self.damage
    }

    pub const fn display_list_revision(&self) -> DisplayListRevision {
        self.display_list_revision
    }

    pub fn plan_compositor_frame(
        &self,
        planner: &mut FramePlanner,
        surface_size: SurfaceSize,
        cause: FrameCause,
    ) -> Result<FrameDecision, FramePlannerError> {
        let damage = self.damage.translated(self.viewport_translation);
        planner.plan(surface_size, self.display_list_revision, &damage, cause)
    }

    pub fn framebuffer(&self) -> &Framebuffer {
        &self.framebuffer
    }

    pub const fn viewport_translation(&self) -> Point {
        self.viewport_translation
    }

    pub fn set_viewport_translation(&mut self, translation: Point) -> Result<bool, RenderError> {
        if !translation.x.is_finite() || !translation.y.is_finite() {
            return Err(RenderError::InvalidViewportTranslation);
        }
        if self.viewport_translation == translation {
            return Ok(false);
        }

        let mut framebuffer = Framebuffer::try_new(self.options.viewport, self.options.background)?;
        framebuffer.rasterize_with_images_and_translation(
            &self.display_list,
            &self.image_resources,
            translation,
        );
        self.viewport_translation = translation;
        self.framebuffer = framebuffer;
        Ok(true)
    }

    pub fn image_resources(&self) -> &ImageResourceStore {
        &self.image_resources
    }

    pub fn image_decode_queue(&self) -> &ImageDecodeQueue {
        &self.image_decodes
    }

    pub fn queue_image_decode(
        &mut self,
        encoded: Vec<u8>,
    ) -> Result<ImageDecodeReservation, RenderError> {
        Ok(self
            .image_decodes
            .enqueue(&mut self.image_resources, encoded)?)
    }

    pub fn begin_image_decode(&mut self) -> Result<Option<ImageDecodeWork>, RenderError> {
        Ok(self.image_decodes.begin_next()?)
    }

    pub fn complete_image_decode(
        &mut self,
        request: ImageDecodeRequestId,
        outcome: ImageDecodeOutcome,
    ) -> Result<ImageDecodeCompletion, RenderError> {
        let reference = self
            .image_decodes
            .complete(&mut self.image_resources, request, outcome)?;

        let visual_change_pending = match reference {
            Some(reference) if display_list_needs_image_refresh(&self.display_list, reference) => {
                self.pending_image_refreshes
                    .insert(reference.id(), reference);
                true
            }
            _ => false,
        };

        Ok(ImageDecodeCompletion {
            reference,
            visual_change_pending,
        })
    }

    pub fn cancel_pending_image_decode(&mut self, request: ImageDecodeRequestId) -> bool {
        self.image_decodes
            .cancel_pending(&mut self.image_resources, request)
    }

    pub fn discard_active_image_decode(
        &mut self,
        request: ImageDecodeRequestId,
    ) -> Result<(), RenderError> {
        self.image_decodes
            .discard_active(&mut self.image_resources, request)?;
        Ok(())
    }

    pub fn dirty_state(&self) -> &DirtyState {
        &self.dirty
    }

    pub fn observability(&self) -> RenderObservability {
        self.observability
    }

    fn install_linked_stylesheet(&mut self, node: NodeId, css: String) -> Result<(), RenderError> {
        self.linked_stylesheets.insert(node, css);
        if let Err(error) = self.resize_render_state(self.options.viewport) {
            self.linked_stylesheets.remove(&node);
            return Err(error);
        }
        Ok(())
    }

    fn install_document_image(
        &mut self,
        node: NodeId,
        image: DecodedImage,
    ) -> Result<(), RenderError> {
        let reference = self.register_image(image)?;
        self.document_images.insert(node, reference);
        if let Err(error) = self.resize_render_state(self.options.viewport) {
            self.document_images.remove(&node);
            self.image_resources.remove(reference.id());
            return Err(error);
        }
        Ok(())
    }

    fn register_image(&mut self, image: DecodedImage) -> Result<ImageResourceRef, RenderError> {
        let id = self
            .image_resources
            .reserve()
            .map_err(ImageDecodeQueueError::from)?;
        match self.image_resources.resolve(id, image) {
            Ok(reference) => Ok(reference),
            Err(error) => {
                self.image_resources.remove(id);
                Err(ImageDecodeQueueError::from(error).into())
            }
        }
    }

    pub(crate) fn resize_render_state(&mut self, viewport: Size) -> Result<(), RenderError> {
        self.resize_render_state_with_controls(viewport, self.controls.clone())
    }

    fn resize_render_state_with_controls(
        &mut self,
        viewport: Size,
        controls: ControlPresentation,
    ) -> Result<(), RenderError> {
        validate_viewport_size(viewport)?;
        validate_document_limits(&self.document, self.limits)?;
        let total_started = Instant::now();

        let stage_started = Instant::now();
        let styles = StyleSet::for_document_with_linked_stylesheets(
            &self.document,
            &self.linked_stylesheets,
        );
        validate_style_limits(&styles, self.limits)?;
        let style = stage_started.elapsed();

        let stage_started = Instant::now();
        let tree = build_layout_tree_with_images(&self.document, &styles, &|node| {
            let image = self
                .image_resources
                .image(*self.document_images.get(&node)?)?;
            Some(Size {
                width: image.width() as f32,
                height: image.height() as f32,
            })
        });
        let layout_tree = stage_started.elapsed();

        let stage_started = Instant::now();
        let fragments = relayout_tree(&tree, viewport);
        let fragment = stage_started.elapsed();
        let layout = LayoutOutput { tree, fragments };
        validate_layout_limits(&layout, self.limits)?;

        let stage_started = Instant::now();
        let control_fragment = controls.form_text.as_ref().and_then(|text| {
            fragment_for_dom(&layout.fragments, text.node).map(|fragment| (text, fragment))
        });
        let control_image = if let Some((text, control)) = control_fragment {
            let rasterizer = match &mut self.form_text_rasterizer {
                Some(rasterizer) => rasterizer,
                slot @ None => {
                    slot.insert(ControlTextRasterizer::new().map_err(RenderError::ControlFont)?)
                }
            };
            match rasterizer
                .rasterize_in_view(
                    control.boxes.content_box,
                    control.style.color,
                    &text.value,
                    text.selection,
                    text.horizontal_offset,
                )
                .map_err(ImageDecodeQueueError::from)?
            {
                Some((image, rect)) => Some((control.id, self.register_image(image)?, rect)),
                None => None,
            }
        } else {
            None
        };
        let frame = (|| {
            let mut display_list =
                build_display_list_with_positioned_images(&layout.fragments, |fragment| {
                    if let Some((id, image, rect)) = control_image {
                        if id == fragment.id {
                            return Some((image, rect));
                        }
                    }
                    let image = *self.document_images.get(&fragment.dom_node?)?;
                    Some((image, fragment.boxes.content_box))
                });
            if let Some(fragment) = controls
                .focus
                .and_then(|node| focused_fragment(&layout.fragments, node))
            {
                display_list.append_focus_ring(fragment);
            }
            validate_display_list_limits(&display_list, self.limits)?;
            let damage = DamageRegion::between(Some(&self.display_list), &display_list);
            let revision = next_display_list_revision(
                self.display_list_revision,
                &self.display_list,
                &display_list,
            )?;
            let paint_list = stage_started.elapsed();

            let stage_started = Instant::now();
            let mut framebuffer = Framebuffer::try_new(viewport, self.options.background)?;
            framebuffer.rasterize_with_images_and_translation(
                &display_list,
                &self.image_resources,
                self.viewport_translation,
            );
            let raster = stage_started.elapsed();
            Ok((
                display_list,
                damage,
                revision,
                framebuffer,
                paint_list,
                raster,
            ))
        })();
        let (display_list, damage, display_list_revision, framebuffer, paint_list, raster) =
            match frame {
                Ok(frame) => frame,
                Err(error) => {
                    if let Some((_, image, _)) = control_image {
                        self.image_resources.remove(image.id());
                    }
                    return Err(error);
                }
            };

        let generation = self.document.generation();
        self.document.prune_mutations_through(generation);
        self.options.viewport = viewport;
        self.styles = styles;
        self.layout = layout;
        self.display_list = display_list;
        self.display_list_revision = display_list_revision;
        self.damage = damage;
        self.framebuffer = framebuffer;
        if let Some(id) = self.form_text_image.take() {
            self.image_resources.remove(id);
        }
        self.form_text_image = control_image.map(|(_, image, _)| image.id());
        self.controls = controls;
        self.pending_image_refreshes.clear();
        self.dirty = DirtyState::clean_at(generation);
        self.observability = RenderObservability {
            timings: RenderTimings {
                parse: Duration::ZERO,
                style,
                layout_tree,
                fragment,
                paint_list,
                raster,
                total: total_started.elapsed(),
            },
            counters: RenderCounters {
                dom_nodes: self.document.node_count(),
                layout_nodes: self.layout.tree.node_count(),
                fragments: self.layout.fragments.fragment_count(),
                display_commands: self.display_list.len(),
                damage_rects: self.damage.rects.len(),
            },
        };
        Ok(())
    }

    fn update_render_state(
        &mut self,
        controls: ControlPresentation,
    ) -> Result<IncrementalReport, RenderError> {
        validate_document_limits(&self.document, self.limits)?;
        let update_started = Instant::now();
        let from_generation = self.dirty.through_generation();
        let (mutations, mutation_history_lost) =
            match self.document.mutation_records_since(from_generation) {
                Ok(records) => (
                    records
                        .map(|record| record.kind.clone())
                        .collect::<Vec<_>>(),
                    false,
                ),
                Err(_) => (Vec::new(), true),
            };
        let mut dirty = self.dirty.clone();
        dirty.capture(&self.document, &self.styles);
        let through_generation = dirty.through_generation();
        let dirty_nodes = dirty.entries().len();
        let no_document_updates =
            !mutation_history_lost && (mutations.is_empty() || dirty_nodes == 0);

        if self.controls != controls
            || (!no_document_updates
                && (!self.linked_stylesheets.is_empty()
                    || !self.document_images.is_empty()
                    || controls.form_text.is_some()
                    || controls.focus.is_some()))
        {
            self.resize_render_state_with_controls(self.options.viewport, controls)?;
            return Ok(IncrementalReport {
                mode: IncrementalMode::FullRebuild,
                from_generation,
                through_generation,
                dirty_nodes,
                patched_nodes: 0,
                retained_display_list: false,
                styles_rebuilt: true,
                elapsed: update_started.elapsed(),
            });
        }

        if no_document_updates && self.pending_image_refreshes.is_empty() {
            dirty.clear();
            self.dirty = dirty;
            self.document.prune_mutations_through(through_generation);
            self.damage = DamageRegion::default();
            return Ok(IncrementalReport {
                mode: IncrementalMode::Unchanged,
                from_generation,
                through_generation,
                dirty_nodes,
                patched_nodes: 0,
                retained_display_list: true,
                styles_rebuilt: false,
                elapsed: update_started.elapsed(),
            });
        }

        let mut display_list = self.display_list.clone();
        let resource_updates = self
            .pending_image_refreshes
            .values()
            .copied()
            .map(|reference| {
                display_list
                    .refresh_image_resource(reference)
                    .updated_commands
            })
            .fold(0usize, usize::saturating_add);

        if no_document_updates {
            dirty.clear();
            self.dirty = dirty;
            self.document.prune_mutations_through(through_generation);

            if resource_updates == 0 {
                self.damage = DamageRegion::default();
                self.pending_image_refreshes.clear();
                return Ok(IncrementalReport {
                    mode: IncrementalMode::Unchanged,
                    from_generation,
                    through_generation,
                    dirty_nodes,
                    patched_nodes: 0,
                    retained_display_list: true,
                    styles_rebuilt: false,
                    elapsed: update_started.elapsed(),
                });
            }

            let damage = DamageRegion::between(Some(&self.display_list), &display_list);
            let display_list_revision = next_display_list_revision(
                self.display_list_revision,
                &self.display_list,
                &display_list,
            )?;
            let viewport_damage = damage.translated(self.viewport_translation);
            self.framebuffer
                .rasterize_damage_with_images_and_translation(
                    &display_list,
                    &viewport_damage,
                    self.options.background,
                    &self.image_resources,
                    self.viewport_translation,
                );
            self.display_list = display_list;
            self.display_list_revision = display_list_revision;
            self.damage = damage;
            self.pending_image_refreshes.clear();
            return Ok(IncrementalReport {
                mode: IncrementalMode::PaintOnlyReuse,
                from_generation,
                through_generation,
                dirty_nodes,
                patched_nodes: 0,
                retained_display_list: true,
                styles_rebuilt: false,
                elapsed: update_started.elapsed(),
            });
        }

        let mut layout = self.layout.clone();

        let mut style_candidates = dirty
            .entries()
            .iter()
            .filter_map(|(node, flags)| flags.style.then_some(*node))
            .collect::<BTreeSet<_>>();
        let mut text_relayout_nodes = BTreeSet::new();
        let mut structural_relayout_nodes = BTreeSet::new();
        let mut formatting_relayout_nodes = BTreeSet::new();
        let mut connected_created_nodes = BTreeSet::new();
        let mut requires_full_rebuild = mutation_history_lost;
        let mut stylesheet_sources_changed = mutation_history_lost;
        for mutation in &mutations {
            match mutation {
                MutationKind::Attribute { node, name }
                    if matches!(name.as_str(), "id" | "class" | "style") =>
                {
                    style_candidates.insert(*node);
                }
                MutationKind::Attribute { .. } => {}
                MutationKind::NodeCreated { node } => {
                    if self.document.is_connected(*node) {
                        connected_created_nodes.insert(*node);
                    }
                }
                MutationKind::ChildAdded { parent, child } => {
                    let stylesheet_source_changed = self.document.is_connected(*parent)
                        && (node_is_within_style_element(&self.document, *parent)
                            || subtree_contains_style_element(&self.document, *child));
                    stylesheet_sources_changed |= stylesheet_source_changed;
                    if self.document.is_connected(*parent) {
                        structural_relayout_nodes.insert(*parent);
                    }
                }
                MutationKind::Reparented {
                    child,
                    old_parent,
                    new_parent,
                } => {
                    let stylesheet_source_changed =
                        subtree_contains_style_element(&self.document, *child)
                            || old_parent.is_some_and(|parent| {
                                node_is_within_style_element(&self.document, parent)
                            })
                            || new_parent.is_some_and(|parent| {
                                node_is_within_style_element(&self.document, parent)
                            });
                    stylesheet_sources_changed |= stylesheet_source_changed;
                    for parent in old_parent.iter().chain(new_parent.iter()) {
                        if self.document.is_connected(*parent) {
                            structural_relayout_nodes.insert(*parent);
                        }
                    }
                }
                MutationKind::CharacterData { node } => {
                    if node_is_within_style_element(&self.document, *node) {
                        stylesheet_sources_changed = true;
                    } else {
                        text_relayout_nodes.insert(*node);
                    }
                }
            }
        }

        if !requires_full_rebuild && !connected_created_nodes.is_empty() {
            let created_nodes_are_covered = connected_created_nodes.iter().all(|created| {
                structural_relayout_nodes
                    .iter()
                    .any(|root| node_is_within_dom_subtree(&self.document, *root, *created))
            });
            if !created_nodes_are_covered {
                requires_full_rebuild = true;
            }
        }

        let rebuilt_styles =
            stylesheet_sources_changed.then(|| StyleSet::for_document(&self.document));
        let new_styles = rebuilt_styles.as_ref().unwrap_or(&self.styles);
        validate_style_limits(new_styles, self.limits)?;
        let mut style_updates = Vec::new();
        let mut geometry_changed = false;
        let mut subtree_relayout_safe = true;
        let mut flow_relayout_nodes = BTreeSet::new();

        if !requires_full_rebuild && !structural_relayout_nodes.is_empty() {
            structural_relayout_nodes =
                minimal_structural_roots(&self.document, &structural_relayout_nodes);
            let structural_roots = structural_relayout_nodes
                .iter()
                .copied()
                .collect::<Vec<_>>();
            if !refresh_layout_subtrees(
                &mut layout.tree,
                &self.document,
                new_styles,
                &structural_roots,
            ) {
                requires_full_rebuild = true;
            } else {
                geometry_changed = true;
                subtree_relayout_safe = false;
                flow_relayout_nodes.extend(structural_roots);
                style_candidates.retain(|candidate| {
                    !structural_relayout_nodes
                        .iter()
                        .any(|root| node_is_within_dom_subtree(&self.document, *root, *candidate))
                });
                text_relayout_nodes.retain(|candidate| {
                    !structural_relayout_nodes
                        .iter()
                        .any(|root| node_is_within_dom_subtree(&self.document, *root, *candidate))
                });
            }
        }

        if !requires_full_rebuild && stylesheet_sources_changed {
            if !collect_stylesheet_formatting_boundary_roots(
                &self.document,
                &self.styles,
                new_styles,
                &layout.tree.root,
                &structural_relayout_nodes,
                &mut formatting_relayout_nodes,
            ) {
                requires_full_rebuild = true;
            } else {
                style_candidates
                    .retain(|candidate| !node_is_within_style_element(&self.document, *candidate));
                collect_layout_dom_nodes(&layout.tree.root, &mut style_candidates);
            }
        }

        if !requires_full_rebuild {
            let mut processed_style_nodes = BTreeSet::new();
            while let Some(node) = style_candidates.pop_first() {
                if !processed_style_nodes.insert(node) {
                    continue;
                }
                let new_style = computed_style(&self.document, node, new_styles);
                let Some(old_style) = layout_style_for_dom(&layout.tree.root, node) else {
                    let Some(current) = self.document.node(node) else {
                        requires_full_rebuild = true;
                        break;
                    };
                    if node_is_within_style_element(&self.document, node) {
                        continue;
                    }
                    if matches!(current.kind, NodeKind::Element(_)) && current.parent.is_some() {
                        if new_style.display_none {
                            continue;
                        }
                        let Some(root) =
                            retained_structural_parent(&self.document, &layout.tree.root, node)
                        else {
                            requires_full_rebuild = true;
                            break;
                        };
                        formatting_relayout_nodes.insert(root);
                        continue;
                    }
                    requires_full_rebuild = true;
                    break;
                };
                if formatting_boundary_changed(old_style, new_style) {
                    let Some(root) =
                        retained_structural_parent(&self.document, &layout.tree.root, node)
                    else {
                        requires_full_rebuild = true;
                        break;
                    };
                    formatting_relayout_nodes.insert(root);
                    continue;
                }
                if old_style != new_style {
                    if fragments_for_dom(&layout.fragments, node).len() > 1 {
                        let Some(root) =
                            retained_structural_parent(&self.document, &layout.tree.root, node)
                        else {
                            requires_full_rebuild = true;
                            break;
                        };
                        formatting_relayout_nodes.insert(root);
                        continue;
                    }
                    if old_style.color != new_style.color
                        || old_style.font_weight != new_style.font_weight
                    {
                        collect_layout_descendant_dom_nodes(
                            &layout.tree.root,
                            node,
                            &mut style_candidates,
                        );
                    }
                    let parent_style = self
                        .document
                        .node(node)
                        .and_then(|current| current.parent)
                        .and_then(|parent| layout_style_for_dom(&layout.tree.root, parent));
                    let parent_is_flex = parent_style.is_some_and(|style| style.display_flex);
                    let parent_is_grid = parent_style.is_some_and(|style| style.display_grid);
                    let flex_container_changed = (old_style.display_flex || new_style.display_flex)
                        && flex_container_layout_changed(old_style, new_style);
                    let grid_container_changed = (old_style.display_grid || new_style.display_grid)
                        && grid_container_layout_changed(old_style, new_style);
                    let layout_changed = layout_style_changed(old_style, new_style)
                        || (parent_is_flex && flex_item_layout_changed(old_style, new_style))
                        || (parent_is_grid && grid_item_layout_changed(old_style, new_style))
                        || flex_container_changed
                        || grid_container_changed;
                    if old_style.font_size != new_style.font_size
                        || old_style.text_align != new_style.text_align
                    {
                        requires_full_rebuild = true;
                        break;
                    }
                    if layout_changed
                        && (!text_relayout_nodes.is_empty()
                            || old_style.display_inline
                            || new_style.display_inline
                            || parent_is_flex
                            || parent_is_grid
                            || flex_container_changed
                            || grid_container_changed)
                    {
                        let Some(root) =
                            retained_structural_parent(&self.document, &layout.tree.root, node)
                        else {
                            requires_full_rebuild = true;
                            break;
                        };
                        formatting_relayout_nodes.insert(root);
                        continue;
                    }
                    geometry_changed |= layout_changed;
                    if layout_changed && vertical_footprint_changed(old_style, new_style) {
                        subtree_relayout_safe = false;
                        flow_relayout_nodes.insert(node);
                    }
                    style_updates.push((node, new_style));
                }
            }
        }

        if !requires_full_rebuild && !formatting_relayout_nodes.is_empty() {
            formatting_relayout_nodes =
                minimal_structural_roots(&self.document, &formatting_relayout_nodes);
            let formatting_roots = formatting_relayout_nodes
                .iter()
                .copied()
                .collect::<Vec<_>>();
            if !refresh_layout_subtrees(
                &mut layout.tree,
                &self.document,
                new_styles,
                &formatting_roots,
            ) {
                requires_full_rebuild = true;
            } else {
                geometry_changed = true;
                subtree_relayout_safe = false;
                flow_relayout_nodes.extend(formatting_roots.iter().copied());
                structural_relayout_nodes.extend(formatting_roots.iter().copied());
                style_updates.retain(|(candidate, _)| {
                    !formatting_relayout_nodes
                        .iter()
                        .any(|root| node_is_within_dom_subtree(&self.document, *root, *candidate))
                });
                text_relayout_nodes.retain(|candidate| {
                    !formatting_relayout_nodes
                        .iter()
                        .any(|root| node_is_within_dom_subtree(&self.document, *root, *candidate))
                });
            }
        }

        if !requires_full_rebuild && !text_relayout_nodes.is_empty() {
            if refresh_text_nodes(
                &mut layout.tree,
                &self.document,
                text_relayout_nodes.iter().copied(),
            ) {
                geometry_changed = true;
                subtree_relayout_safe = false;
                flow_relayout_nodes.extend(text_relayout_nodes.iter().copied());
            } else {
                requires_full_rebuild = true;
            }
        }

        let mode;
        let patched_nodes;
        let retained_display_list;
        let damage;
        if requires_full_rebuild {
            let styles = rebuilt_styles.as_ref().unwrap_or(&self.styles);
            layout = layout_document_with_styles(&self.document, styles, self.options.viewport);
            display_list = build_display_list(&layout.fragments);
            damage = DamageRegion::between(Some(&self.display_list), &display_list);
            mode = IncrementalMode::FullRebuild;
            patched_nodes = 0;
            retained_display_list = false;
        } else if style_updates.is_empty()
            && text_relayout_nodes.is_empty()
            && structural_relayout_nodes.is_empty()
        {
            damage = DamageRegion::default();
            mode = IncrementalMode::Unchanged;
            patched_nodes = 0;
            retained_display_list = true;
        } else if geometry_changed && subtree_relayout_safe {
            patched_nodes = style_updates.len();
            for &(node, style) in &style_updates {
                patch_layout_style(&mut layout.tree.root, node, style);
            }

            let mut subtree_applied = true;
            let mut retained_display = true;
            for &(node, _) in &style_updates {
                let previous_fragment = fragment_for_dom(&layout.fragments, node).cloned();
                if previous_fragment.is_none()
                    || !relayout_fragment_subtree(&layout.tree, &mut layout.fragments, node)
                {
                    subtree_applied = false;
                    break;
                }
                let current_fragment = fragment_for_dom(&layout.fragments, node).cloned();
                let (Some(previous_fragment), Some(current_fragment)) =
                    (previous_fragment, current_fragment)
                else {
                    subtree_applied = false;
                    break;
                };
                retained_display &= replace_display_items_for_fragment(
                    &mut display_list,
                    &previous_fragment,
                    &current_fragment,
                );
            }

            if subtree_applied {
                if !retained_display {
                    display_list = build_display_list(&layout.fragments);
                }
                mode = IncrementalMode::SubtreeRelayout;
                retained_display_list = retained_display;
            } else {
                layout.fragments = relayout_tree(&layout.tree, self.options.viewport);
                display_list = build_display_list(&layout.fragments);
                mode = IncrementalMode::GeometryRelayout;
                retained_display_list = false;
            }
            damage = DamageRegion::between(Some(&self.display_list), &display_list);
        } else if geometry_changed {
            patched_nodes =
                style_updates.len() + text_relayout_nodes.len() + structural_relayout_nodes.len();
            for &(node, style) in &style_updates {
                patch_layout_style(&mut layout.tree.root, node, style);
            }
            let flow_nodes = flow_relayout_nodes.into_iter().collect::<Vec<_>>();
            let flow_start =
                fragment_flow_start_index(&layout.tree, &layout.fragments, &flow_nodes);
            let previous_flow_fragments =
                flow_start.map(|start| layout.fragments.root.children[start..].to_vec());
            if relayout_fragment_flow(&layout.tree, &mut layout.fragments, &flow_nodes) {
                mode = IncrementalMode::FlowRelayout;
                let retained_display = match (flow_start, previous_flow_fragments.as_deref()) {
                    (Some(start), Some(previous)) => replace_display_items_for_fragments(
                        &mut display_list,
                        previous,
                        &layout.fragments.root.children[start..],
                    ),
                    _ => false,
                };
                if !retained_display {
                    display_list = build_display_list(&layout.fragments);
                }
                retained_display_list = retained_display;
            } else {
                layout.fragments = relayout_tree(&layout.tree, self.options.viewport);
                display_list = build_display_list(&layout.fragments);
                mode = IncrementalMode::GeometryRelayout;
                retained_display_list = false;
            }
            damage = DamageRegion::between(Some(&self.display_list), &display_list);
        } else {
            patched_nodes = style_updates.len();
            let mut retained_display = true;
            for &(node, style) in &style_updates {
                let previous_fragment = fragment_for_dom(&layout.fragments, node).cloned();
                patch_layout_style(&mut layout.tree.root, node, style);
                patch_fragment_style(&mut layout.fragments.root, node, style);
                let current_fragment = fragment_for_dom(&layout.fragments, node).cloned();
                match (previous_fragment, current_fragment) {
                    (Some(previous_fragment), Some(current_fragment)) => {
                        retained_display &= replace_display_items_for_fragment(
                            &mut display_list,
                            &previous_fragment,
                            &current_fragment,
                        );
                    }
                    _ => retained_display = false,
                }
            }
            if !retained_display {
                display_list = build_display_list(&layout.fragments);
            }
            damage = DamageRegion::between(Some(&self.display_list), &display_list);
            mode = IncrementalMode::PaintOnlyReuse;
            retained_display_list = retained_display;
        }

        let styles = rebuilt_styles.as_ref().unwrap_or(&self.styles);
        validate_render_state_limits(styles, &layout, &display_list, self.limits)?;
        let display_list_revision = next_display_list_revision(
            self.display_list_revision,
            &self.display_list,
            &display_list,
        )?;

        let viewport_damage = damage.translated(self.viewport_translation);
        self.framebuffer
            .rasterize_damage_with_images_and_translation(
                &display_list,
                &viewport_damage,
                self.options.background,
                &self.image_resources,
                self.viewport_translation,
            );
        if let Some(styles) = rebuilt_styles {
            self.styles = styles;
        }
        self.layout = layout;
        self.display_list = display_list;
        self.display_list_revision = display_list_revision;
        self.damage = damage;
        self.pending_image_refreshes.clear();
        dirty.clear();
        self.dirty = dirty;
        self.document.prune_mutations_through(through_generation);

        Ok(IncrementalReport {
            mode,
            from_generation,
            through_generation,
            dirty_nodes,
            patched_nodes,
            retained_display_list,
            styles_rebuilt: stylesheet_sources_changed,
            elapsed: update_started.elapsed(),
        })
    }
}

fn display_list_needs_image_refresh(
    display_list: &DisplayList,
    reference: ImageResourceRef,
) -> bool {
    display_list.commands().iter().any(|command| {
        matches!(
            command,
            DisplayCommand::DrawImage { image, .. }
                if image.id() == reference.id() && image.revision() < reference.revision()
        )
    })
}

fn next_display_list_revision(
    revision: DisplayListRevision,
    previous: &DisplayList,
    current: &DisplayList,
) -> Result<DisplayListRevision, RenderError> {
    if previous == current {
        return Ok(revision);
    }
    let next = revision
        .get()
        .checked_add(1)
        .ok_or(RenderError::DisplayListRevisionExhausted)?;
    Ok(DisplayListRevision::new(next))
}

pub fn render_html(source: &str, options: RenderOptions) -> Result<RenderOutput, RenderError> {
    render_html_with_limits(source, options, RenderLimits::default())
}

pub fn render_html_with_limits(
    source: &str,
    options: RenderOptions,
    limits: RenderLimits,
) -> Result<RenderOutput, RenderError> {
    render_html_against_with_limits(source, options, None, limits)
}

pub fn render_html_against(
    source: &str,
    options: RenderOptions,
    previous_display_list: Option<&DisplayList>,
) -> Result<RenderOutput, RenderError> {
    render_html_against_with_limits(
        source,
        options,
        previous_display_list,
        RenderLimits::default(),
    )
}

pub fn render_html_against_with_limits(
    source: &str,
    options: RenderOptions,
    previous_display_list: Option<&DisplayList>,
    limits: RenderLimits,
) -> Result<RenderOutput, RenderError> {
    validate_viewport_size(options.viewport)?;
    if !limits.is_valid() {
        return Err(RenderError::InvalidRenderLimits);
    }
    if source.len() > limits.max_document_source_bytes {
        return Err(RenderError::DocumentSourceLimitExceeded {
            bytes: source.len(),
            limit: limits.max_document_source_bytes,
        });
    }
    let total_started = Instant::now();

    let stage_started = Instant::now();
    let document = rarog_html::parse(source);
    let parse = stage_started.elapsed();
    validate_document_limits(&document, limits)?;

    let stage_started = Instant::now();
    let styles = StyleSet::for_document(&document);
    validate_style_limits(&styles, limits)?;
    let style = stage_started.elapsed();

    let stage_started = Instant::now();
    let tree = build_layout_tree(&document, &styles);
    let layout_tree = stage_started.elapsed();

    let stage_started = Instant::now();
    let fragments = relayout_tree(&tree, options.viewport);
    let fragment = stage_started.elapsed();
    let layout = LayoutOutput { tree, fragments };
    validate_layout_limits(&layout, limits)?;

    let stage_started = Instant::now();
    let display_list = build_display_list(&layout.fragments);
    validate_display_list_limits(&display_list, limits)?;
    let damage = DamageRegion::between(previous_display_list, &display_list);
    let paint_list = stage_started.elapsed();

    let stage_started = Instant::now();
    let mut framebuffer = Framebuffer::try_new(options.viewport, options.background)?;
    framebuffer.rasterize(&display_list);
    let raster = stage_started.elapsed();

    let observability = RenderObservability {
        timings: RenderTimings {
            parse,
            style,
            layout_tree,
            fragment,
            paint_list,
            raster,
            total: total_started.elapsed(),
        },
        counters: RenderCounters {
            dom_nodes: document.node_count(),
            layout_nodes: layout.tree.node_count(),
            fragments: layout.fragments.fragment_count(),
            display_commands: display_list.len(),
            damage_rects: damage.rects.len(),
        },
    };

    Ok(RenderOutput {
        document,
        styles,
        layout,
        display_list,
        damage,
        framebuffer,
        observability,
    })
}

fn validate_document_limits(document: &Document, limits: RenderLimits) -> Result<(), RenderError> {
    if !limits.is_valid() {
        return Err(RenderError::InvalidRenderLimits);
    }
    let nodes = document.node_count();
    if nodes > limits.max_dom_nodes {
        return Err(RenderError::DomNodeLimitExceeded {
            nodes,
            limit: limits.max_dom_nodes,
        });
    }
    let depth = document.max_depth();
    if depth > limits.max_dom_depth {
        return Err(RenderError::DomDepthLimitExceeded {
            depth,
            limit: limits.max_dom_depth,
        });
    }
    let scalars = document.text_scalar_count();
    if scalars > limits.max_text_scalars {
        return Err(RenderError::TextScalarLimitExceeded {
            scalars,
            limit: limits.max_text_scalars,
        });
    }
    Ok(())
}

fn validate_style_limits(styles: &StyleSet, limits: RenderLimits) -> Result<(), RenderError> {
    let rules = styles.rule_count();
    if rules > limits.max_css_rules {
        return Err(RenderError::CssRuleLimitExceeded {
            rules,
            limit: limits.max_css_rules,
        });
    }
    Ok(())
}

fn validate_layout_limits(layout: &LayoutOutput, limits: RenderLimits) -> Result<(), RenderError> {
    let fragments = layout.fragments.fragment_count();
    if fragments > limits.max_fragments {
        return Err(RenderError::FragmentLimitExceeded {
            fragments,
            limit: limits.max_fragments,
        });
    }
    Ok(())
}

fn validate_display_list_limits(
    display_list: &DisplayList,
    limits: RenderLimits,
) -> Result<(), RenderError> {
    display_list.validate()?;
    let commands = display_list.len();
    if commands > limits.max_display_commands {
        return Err(RenderError::DisplayCommandLimitExceeded {
            commands,
            limit: limits.max_display_commands,
        });
    }
    Ok(())
}

fn validate_render_state_limits(
    styles: &StyleSet,
    layout: &LayoutOutput,
    display_list: &DisplayList,
    limits: RenderLimits,
) -> Result<(), RenderError> {
    validate_style_limits(styles, limits)?;
    validate_layout_limits(layout, limits)?;
    validate_display_list_limits(display_list, limits)
}

fn validate_viewport_size(viewport: Size) -> Result<(), RenderError> {
    if !viewport.width.is_finite()
        || !viewport.height.is_finite()
        || viewport.width < 0.0
        || viewport.height < 0.0
    {
        return Err(RenderError::InvalidViewportSize);
    }
    Ok(())
}

fn node_is_within_style_element(document: &Document, mut node: NodeId) -> bool {
    while let Some(current) = document.node(node) {
        if let NodeKind::Element(element) = &current.kind {
            if element.tag_name.as_str() == "style" {
                return true;
            }
        }
        let Some(parent) = current.parent else {
            return false;
        };
        node = parent;
    }
    false
}

fn minimal_structural_roots(document: &Document, roots: &BTreeSet<NodeId>) -> BTreeSet<NodeId> {
    roots
        .iter()
        .copied()
        .filter(|candidate| {
            !roots.iter().copied().any(|other| {
                other != *candidate && node_is_within_dom_subtree(document, other, *candidate)
            })
        })
        .collect()
}

fn node_is_within_dom_subtree(document: &Document, root: NodeId, mut node: NodeId) -> bool {
    let mut remaining = document.node_count().saturating_add(1);
    while remaining > 0 {
        if node == root {
            return true;
        }
        let Some(parent) = document.node(node).and_then(|node| node.parent) else {
            return false;
        };
        node = parent;
        remaining -= 1;
    }
    false
}

fn subtree_contains_style_element(document: &Document, root: NodeId) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let Some(current) = document.node(node) else {
            continue;
        };
        if matches!(&current.kind, NodeKind::Element(element) if element.tag_name.as_str() == "style")
        {
            return true;
        }
        stack.extend_from_slice(&current.children);
    }
    false
}

fn formatting_boundary_changed(before: ComputedStyle, after: ComputedStyle) -> bool {
    before.display_none != after.display_none
        || before.display_inline != after.display_inline
        || before.display_flex != after.display_flex
        || before.display_grid != after.display_grid
        || before.establishes_bfc != after.establishes_bfc
        || before.white_space != after.white_space
}

fn retained_structural_parent(
    document: &Document,
    layout_root: &LayoutNode,
    node: NodeId,
) -> Option<NodeId> {
    let mut current = document.node(node)?.parent?;
    let mut remaining = document.node_count().saturating_add(1);
    while remaining > 0 {
        if layout_style_for_dom(layout_root, current).is_some() {
            return Some(current);
        }
        current = document.node(current)?.parent?;
        remaining -= 1;
    }
    None
}

fn collect_stylesheet_formatting_boundary_roots(
    document: &Document,
    old_styles: &StyleSet,
    new_styles: &StyleSet,
    layout_root: &LayoutNode,
    structural_roots: &BTreeSet<NodeId>,
    output: &mut BTreeSet<NodeId>,
) -> bool {
    let mut stack = vec![document.root()];

    while let Some(node) = stack.pop() {
        if structural_roots
            .iter()
            .any(|root| node_is_within_dom_subtree(document, *root, node))
        {
            continue;
        }
        let Some(current) = document.node(node) else {
            continue;
        };
        if matches!(&current.kind, NodeKind::Element(_))
            && !node_is_within_style_element(document, node)
        {
            let old_style = computed_style(document, node, old_styles);
            let new_style = computed_style(document, node, new_styles);
            if formatting_boundary_changed(old_style, new_style) {
                let Some(root) = retained_structural_parent(document, layout_root, node) else {
                    return false;
                };
                output.insert(root);
            }
        }
        stack.extend_from_slice(&current.children);
    }
    true
}

fn layout_style_for_dom(node: &LayoutNode, dom_node: NodeId) -> Option<ComputedStyle> {
    if node.dom_node == Some(dom_node) {
        return Some(node.style);
    }
    node.children
        .iter()
        .find_map(|child| layout_style_for_dom(child, dom_node))
}

fn collect_layout_descendant_dom_nodes(
    node: &LayoutNode,
    dom_node: NodeId,
    output: &mut BTreeSet<NodeId>,
) -> bool {
    if node.dom_node == Some(dom_node) {
        for child in &node.children {
            collect_layout_dom_nodes(child, output);
        }
        return true;
    }
    node.children
        .iter()
        .any(|child| collect_layout_descendant_dom_nodes(child, dom_node, output))
}

fn collect_layout_dom_nodes(node: &LayoutNode, output: &mut BTreeSet<NodeId>) {
    if let Some(dom_node) = node.dom_node {
        output.insert(dom_node);
    }
    for child in &node.children {
        collect_layout_dom_nodes(child, output);
    }
}

fn patch_layout_style(node: &mut LayoutNode, dom_node: NodeId, style: ComputedStyle) {
    if node.dom_node == Some(dom_node) {
        node.style = style;
    }
    for child in &mut node.children {
        patch_layout_style(child, dom_node, style);
    }
}

fn patch_fragment_style(fragment: &mut Fragment, dom_node: NodeId, style: ComputedStyle) {
    if fragment.dom_node == Some(dom_node) {
        fragment.style = style;
    }
    for child in &mut fragment.children {
        patch_fragment_style(child, dom_node, style);
    }
}

fn layout_style_changed(before: ComputedStyle, after: ComputedStyle) -> bool {
    before.width != after.width
        || before.height != after.height
        || before.min_width != after.min_width
        || before.max_width != after.max_width
        || before.min_height != after.min_height
        || before.max_height != after.max_height
        || before.margin != after.margin
        || before.border_width != after.border_width
        || before.padding != after.padding
        || before.display_none != after.display_none
        || before.display_inline != after.display_inline
        || before.display_flex != after.display_flex
        || before.display_grid != after.display_grid
        || before.establishes_bfc != after.establishes_bfc
        || before.vertical_align != after.vertical_align
}

fn flex_container_layout_changed(before: ComputedStyle, after: ComputedStyle) -> bool {
    before.justify_content != after.justify_content
        || before.align_items != after.align_items
        || before.align_content != after.align_content
        || before.flex_wrap != after.flex_wrap
        || before.flex_direction != after.flex_direction
        || before.row_gap != after.row_gap
        || before.column_gap != after.column_gap
}

fn flex_item_layout_changed(before: ComputedStyle, after: ComputedStyle) -> bool {
    before.flex_grow != after.flex_grow
        || before.flex_shrink != after.flex_shrink
        || before.align_self != after.align_self
}

fn grid_container_layout_changed(before: ComputedStyle, after: ComputedStyle) -> bool {
    before.grid_template_columns != after.grid_template_columns
        || before.grid_template_rows != after.grid_template_rows
        || before.justify_content != after.justify_content
        || before.align_content != after.align_content
        || before.align_items != after.align_items
        || before.justify_items != after.justify_items
        || before.row_gap != after.row_gap
        || before.column_gap != after.column_gap
}

fn grid_item_layout_changed(before: ComputedStyle, after: ComputedStyle) -> bool {
    before.grid_column_start != after.grid_column_start
        || before.grid_row_start != after.grid_row_start
        || before.grid_column_span != after.grid_column_span
        || before.grid_row_span != after.grid_row_span
        || before.align_self != after.align_self
        || before.justify_self != after.justify_self
}

fn vertical_footprint_changed(before: ComputedStyle, after: ComputedStyle) -> bool {
    before.height != after.height
        || before.min_height != after.min_height
        || before.max_height != after.max_height
        || before.margin.top != after.margin.top
        || before.margin.bottom != after.margin.bottom
        || before.border_width.top != after.border_width.top
        || before.border_width.bottom != after.border_width.bottom
        || before.padding.top != after.padding.top
        || before.padding.bottom != after.padding.bottom
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use rarog_dom::NodeKind;

    fn render_ok(source: &str, options: RenderOptions) -> RenderOutput {
        render_html(source, options).expect("valid test viewport")
    }

    fn render_against_ok(
        source: &str,
        options: RenderOptions,
        previous: Option<&DisplayList>,
    ) -> RenderOutput {
        render_html_against(source, options, previous).expect("valid test viewport")
    }

    fn session(source: &str, options: RenderOptions) -> RenderSession {
        RenderSession::new(source, options).expect("valid test viewport")
    }

    const DETERMINISTIC_FIXTURE: &str = "<style>.card { width:80px; padding:4px; background:#112233; } #hero { border-width:2px; border-color:#000000; }</style><div id=\"hero\" class=\"card\">Rarog</div>";

    fn deterministic_options() -> RenderOptions {
        RenderOptions {
            viewport: Size {
                width: 160.0,
                height: 90.0,
            },
            background: Color::WHITE,
        }
    }

    fn first_element(document: &Document) -> NodeId {
        fn find(document: &Document, node: NodeId) -> Option<NodeId> {
            let current = document.node(node)?;
            if let NodeKind::Element(element) = &current.kind {
                if !matches!(
                    element.tag_name.as_str(),
                    "html" | "head" | "body" | "style"
                ) {
                    return Some(node);
                }
            }
            current
                .children
                .iter()
                .find_map(|child| find(document, *child))
        }

        find(document, document.root()).expect("fixture contains a content element")
    }

    fn element_with_id(document: &Document, id: &str) -> NodeId {
        fn find(document: &Document, node: NodeId, id: &str) -> Option<NodeId> {
            if let Some(dom_node) = document.node(node) {
                if let NodeKind::Element(element) = &dom_node.kind {
                    if element.attributes.get("id").map(String::as_str) == Some(id) {
                        return Some(node);
                    }
                }
            }
            document
                .children(node)
                .unwrap_or(&[])
                .iter()
                .find_map(|child| find(document, *child, id))
        }

        find(document, document.root(), id).expect("fixture contains requested id")
    }

    fn layout_id_for_dom(
        node: &LayoutNode,
        dom_node: NodeId,
    ) -> Option<rarog_layout::LayoutNodeId> {
        if node.dom_node == Some(dom_node) {
            return Some(node.id);
        }
        node.children
            .iter()
            .find_map(|child| layout_id_for_dom(child, dom_node))
    }

    #[test]
    fn full_render_exposes_stage_observability_without_affecting_identity() {
        let first = render_ok(DETERMINISTIC_FIXTURE, deterministic_options());
        let second = render_ok(DETERMINISTIC_FIXTURE, deterministic_options());
        let counters = first.observability.counters;

        assert_eq!(counters.dom_nodes, first.document.node_count());
        assert_eq!(counters.layout_nodes, first.layout.tree.node_count());
        assert_eq!(counters.fragments, first.layout.fragments.fragment_count());
        assert_eq!(counters.display_commands, first.display_list.len());
        assert_eq!(counters.damage_rects, first.damage.rects.len());
        assert!(first.observability.timings.total >= first.observability.timings.raster);
        assert_eq!(
            first.deterministic_signature_hash(),
            second.deterministic_signature_hash()
        );
    }

    #[test]
    fn incremental_report_exposes_elapsed_time_and_path_counts() {
        let mut session = session(DETERMINISTIC_FIXTURE, deterministic_options());
        let hero = element_with_id(session.document(), "hero");
        session
            .document_mut()
            .set_attribute(hero, "style", "background:#445566")
            .unwrap();

        let report = session.update().expect("incremental update succeeds");
        assert_eq!(report.mode, IncrementalMode::PaintOnlyReuse);
        assert!(report.dirty_nodes >= 1);
        assert_eq!(report.patched_nodes, 1);
        let _elapsed = report.elapsed;
    }

    #[test]
    fn render_session_retains_image_resources_across_render_updates() {
        let mut session = session("<div>Rarog</div>", deterministic_options());
        let id = session.image_resources.reserve().unwrap();
        let reference = session
            .image_resources
            .resolve(
                id,
                rarog_resources::DecodedImage::try_new(1, 1, vec![Color::BLACK]).unwrap(),
            )
            .unwrap();

        assert!(session.image_resources().image(reference).is_some());
        session
            .resize(Size {
                width: 200.0,
                height: 100.0,
            })
            .unwrap();
        assert!(session.image_resources().image(reference).is_some());
        session.update().unwrap();
        assert!(session.image_resources().image(reference).is_some());
    }

    #[test]
    fn completed_image_decode_becomes_damage_visible_on_next_update() {
        let mut session = session("<div>Rarog</div>", deterministic_options());
        session.damage = DamageRegion::default();

        let reservation = session.queue_image_decode(vec![1, 2, 3]).unwrap();
        let pending = session
            .image_resources()
            .revision_ref(reservation.resource())
            .unwrap();
        session.display_list = DisplayList::try_from_parts(
            vec![rarog_paint::DisplayItemId {
                source: 99,
                fragment: 1,
                slot: 0,
            }],
            vec![rarog_paint::DisplayCommand::DrawImage {
                rect: rarog_types::Rect::new(0.0, 0.0, 2.0, 2.0),
                image: pending,
            }],
        )
        .unwrap();
        let revision = session.display_list_revision();

        let work = session.begin_image_decode().unwrap().unwrap();
        assert_eq!(work.request(), reservation.request());
        let completion = session
            .complete_image_decode(
                work.request(),
                ImageDecodeOutcome::Ready(
                    rarog_resources::DecodedImage::try_new(
                        1,
                        1,
                        vec![Color::rgb(0xff, 0x00, 0x00)],
                    )
                    .unwrap(),
                ),
            )
            .unwrap();
        let ready = completion.reference.unwrap();

        assert!(completion.visual_change_pending);
        assert_eq!(
            session.display_list.commands()[0],
            rarog_paint::DisplayCommand::DrawImage {
                rect: rarog_types::Rect::new(0.0, 0.0, 2.0, 2.0),
                image: pending,
            }
        );
        assert!(session.image_resources().image(ready).is_some());

        let report = session.update().unwrap();
        assert_eq!(report.mode, IncrementalMode::PaintOnlyReuse);
        assert_eq!(
            session.display_list_revision(),
            DisplayListRevision::new(revision.get() + 1)
        );
        assert_eq!(
            session.damage().rects,
            vec![rarog_types::Rect::new(0.0, 0.0, 2.0, 2.0)]
        );
        assert_eq!(
            session.display_list.commands()[0],
            rarog_paint::DisplayCommand::DrawImage {
                rect: rarog_types::Rect::new(0.0, 0.0, 2.0, 2.0),
                image: ready,
            }
        );
        assert_eq!(
            &session.framebuffer().to_rgba8()[..4],
            &[0xff, 0x00, 0x00, 0xff]
        );
    }

    #[test]
    fn unreferenced_image_completion_does_not_create_render_work() {
        let mut session = session("<div>Rarog</div>", deterministic_options());
        let reservation = session.queue_image_decode(vec![7]).unwrap();
        let work = session.begin_image_decode().unwrap().unwrap();

        let completion = session
            .complete_image_decode(
                work.request(),
                ImageDecodeOutcome::Ready(
                    rarog_resources::DecodedImage::try_new(1, 1, vec![Color::BLACK]).unwrap(),
                ),
            )
            .unwrap();

        assert_eq!(completion.reference.unwrap().id(), reservation.resource());
        assert!(!completion.visual_change_pending);
        let report = session.update().unwrap();
        assert_eq!(report.mode, IncrementalMode::Unchanged);
        assert!(session.damage().rects.is_empty());
    }

    #[test]
    fn bootstrap_pipeline_produces_commands_and_fragments() {
        let output = render_ok(
            "<html><body><div style=\"background:#ffffff;height:32px\">x</div></body></html>",
            RenderOptions::default(),
        );

        assert!(!output.display_list.is_empty());
        assert!(!output.layout.fragments.root.children.is_empty());
        assert_eq!(output.framebuffer.width, 1024);
        assert_eq!(output.framebuffer.height, 768);
    }

    #[test]
    fn box_model_reaches_paint_without_layout_drawing_directly() {
        let output = render_ok(
            "<div style=\"width:100px;height:20px;padding:10px;border-width:2px;\
             border-color:#000000;background:#ffffff\">x</div>",
            RenderOptions {
                viewport: Size {
                    width: 320.0,
                    height: 200.0,
                },
                background: Color::WHITE,
            },
        );

        let node = first_element(&output.document);
        let fragment =
            fragment_for_dom(&output.layout.fragments, node).expect("content fragment exists");
        assert_eq!(fragment.boxes.content_box.size.width, 100.0);
        assert_eq!(fragment.boxes.border_box.size.width, 124.0);
        assert!(output.display_list.len() >= 6);
    }

    #[test]
    fn author_stylesheet_cascade_reaches_rendering() {
        let output = render_ok(DETERMINISTIC_FIXTURE, deterministic_options());
        let hero = element_with_id(&output.document, "hero");
        let fragment =
            fragment_for_dom(&output.layout.fragments, hero).expect("hero fragment exists");

        assert_eq!(fragment.boxes.content_box.size.width, 80.0);
        assert_eq!(fragment.style.background, Color::rgb(0x11, 0x22, 0x33));
        assert_eq!(fragment.style.border_width.top, 2.0);
    }

    #[test]
    fn damage_is_empty_when_display_list_is_unchanged() {
        let first = render_ok(DETERMINISTIC_FIXTURE, deterministic_options());
        let second = render_against_ok(
            DETERMINISTIC_FIXTURE,
            deterministic_options(),
            Some(&first.display_list),
        );

        assert!(second.damage.rects.is_empty());
    }

    #[test]
    fn dirty_state_persists_until_render_consumes_it() {
        let mut document = rarog_html::parse("<div id=\"hero\">Rarog</div>");
        let node = first_element(&document);
        let mut dirty = DirtyState::clean_at(document.generation());

        document.set_attribute(node, "class", "hot").unwrap();
        let styles = StyleSet::for_document(&document);
        dirty.capture(&document, &styles);

        assert_eq!(dirty.through_generation(), document.generation());
        assert_eq!(
            dirty.entries().get(&node),
            Some(&DirtyFlags::STYLE_LAYOUT_PAINT)
        );
        dirty.clear();
        assert!(dirty.is_clean());
    }

    #[test]
    fn render_session_prunes_consumed_mutation_history() {
        let mut session = session(
            "<div style=\"width:80px;height:20px\">Rarog</div>",
            deterministic_options(),
        );
        let node = first_element(session.document());
        assert_eq!(session.document().mutation_record_count(), 0);

        session
            .document_mut()
            .set_attribute(node, "title", "metadata")
            .unwrap();
        assert_eq!(session.document().mutation_record_count(), 1);
        session.update().expect("metadata update succeeds");

        assert_eq!(session.document().mutation_record_count(), 0);
        assert_eq!(
            session.document().mutation_history_floor(),
            session.document().generation()
        );
    }

    #[test]
    fn resize_preserves_current_document_state() {
        let source =
            "<div id=\"hero\" style=\"width:80px;height:20px;background:#112233\">Rarog</div>";
        let expected_source =
            "<div id=\"hero\" style=\"width:96px;height:20px;background:#445566\">Rarog</div>";
        let mut session = session(source, deterministic_options());
        let hero = element_with_id(session.document(), "hero");
        session
            .document_mut()
            .set_attribute(hero, "style", "width:96px;height:20px;background:#445566")
            .unwrap();

        let resized_options = RenderOptions {
            viewport: Size {
                width: 220.0,
                height: 120.0,
            },
            background: Color::WHITE,
        };
        session.resize(resized_options.viewport).unwrap();
        let expected = render_ok(expected_source, resized_options);

        assert_eq!(session.framebuffer().width, 220);
        assert_eq!(session.framebuffer().height, 120);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(session.document().mutation_record_count(), 0);
        assert!(session.dirty_state().is_clean());
        assert_eq!(session.observability().timings.parse, Duration::ZERO);
    }

    #[test]
    fn paint_only_update_reuses_layout_and_fragment_geometry() {
        let mut session = session(
            "<div style=\"width:80px;height:20px;background:#112233\">Rarog</div>",
            deterministic_options(),
        );
        let node = first_element(session.document());
        let layout_before = session.layout().tree.snapshot();
        let fragments_before = session.layout().fragments.snapshot();
        let framebuffer_before = session.framebuffer().stable_hash64();

        session
            .document_mut()
            .set_attribute(node, "style", "width:80px;height:20px;background:#445566")
            .unwrap();
        let report = session.update().expect("incremental update succeeds");

        assert_eq!(report.mode, IncrementalMode::PaintOnlyReuse);
        assert_eq!(report.patched_nodes, 1);
        assert_eq!(session.layout().tree.snapshot(), layout_before);
        assert_eq!(session.layout().fragments.snapshot(), fragments_before);
        assert_ne!(session.framebuffer().stable_hash64(), framebuffer_before);
        assert!(!session.damage().rects.is_empty());
        assert!(session.dirty_state().is_clean());
    }

    #[test]
    fn flex_item_geometry_change_relayouts_the_parent_row() {
        let source = r#"<div id="flex" style="display:flex;width:100px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:30px;height:10px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;width:100px"><div id="first" style="width:40px;height:10px;background:#112233"></div><div id="second" style="width:30px;height:10px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");
        let flex_x = fragment_for_dom(&session.layout().fragments, flex)
            .expect("flex container exists")
            .boxes
            .content_box
            .origin
            .x;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item exists")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 20.0
        );

        session
            .document_mut()
            .set_attribute(first, "style", "width:40px;height:10px;background:#112233")
            .unwrap();
        let report = session.update().expect("flex row update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item remains")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 40.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn grid_track_change_relayouts_explicit_grid_and_matches_fresh_render() {
        let source = r#"<div id="grid" style="display:grid;width:100px;grid-template-columns:40px 60px;grid-template-rows:20px"><div id="item" style="grid-row-start:1;grid-column-start:2;background:#112233"></div></div>"#;
        let expected_source = r#"<div id="grid" style="display:grid;width:100px;grid-template-columns:60px 40px;grid-template-rows:20px"><div id="item" style="grid-row-start:1;grid-column-start:2;background:#112233"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let grid = element_with_id(session.document(), "grid");
        let item = element_with_id(session.document(), "item");

        session
            .document_mut()
            .set_attribute(
                grid,
                "style",
                "display:grid;width:100px;grid-template-columns:60px 40px;grid-template-rows:20px",
            )
            .unwrap();
        let report = session.update().expect("grid track update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let grid_x = fragment_for_dom(&session.layout().fragments, grid)
            .expect("grid container remains")
            .boxes
            .content_box
            .origin
            .x;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, item)
                .expect("grid item remains")
                .boxes
                .border_box
                .origin
                .x,
            grid_x + 60.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn grid_item_self_alignment_change_relayouts_parent_and_matches_fresh_render() {
        let source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px"><div id="item" style="width:20px;height:10px;justify-self:start;align-self:start;background:#112233"></div></div>"#;
        let expected_source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px"><div id="item" style="width:20px;height:10px;justify-self:end;align-self:end;background:#112233"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let grid = element_with_id(session.document(), "grid");
        let item = element_with_id(session.document(), "item");

        session
            .document_mut()
            .set_attribute(
                item,
                "style",
                "width:20px;height:10px;justify-self:end;align-self:end;background:#112233",
            )
            .unwrap();
        let report = session
            .update()
            .expect("grid self-alignment update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let grid_fragment =
            fragment_for_dom(&session.layout().fragments, grid).expect("grid container remains");

        let item_origin = fragment_for_dom(&session.layout().fragments, item)
            .expect("grid item remains")
            .boxes
            .border_box
            .origin;
        assert_eq!(
            item_origin.x,
            grid_fragment.boxes.content_box.origin.x + 40.0
        );
        assert_eq!(
            item_origin.y,
            grid_fragment.boxes.content_box.origin.y + 30.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn grid_content_distribution_change_relayouts_parent_and_matches_fresh_render() {
        let source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:auto;grid-template-rows:20px"><div id="item">hello</div></div>"#;
        let expected_source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:auto;grid-template-rows:20px;justify-content:flex-start"><div id="item">hello</div></div>"#;
        let mut session = session(source, deterministic_options());
        let grid = element_with_id(session.document(), "grid");

        session
            .document_mut()
            .set_attribute(
                grid,
                "style",
                "display:grid;width:60px;grid-template-columns:auto;grid-template-rows:20px;justify-content:flex-start",
            )
            .unwrap();
        let report = session
            .update()
            .expect("grid content-distribution update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn grid_justify_items_change_relayouts_auto_justified_item_and_matches_fresh_render() {
        let source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px;justify-items:start"><div id="item" style="width:20px;height:10px;background:#112233"></div></div>"#;
        let expected_source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px;justify-items:end"><div id="item" style="width:20px;height:10px;background:#112233"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let grid = element_with_id(session.document(), "grid");
        let item = element_with_id(session.document(), "item");

        session
            .document_mut()
            .set_attribute(
                grid,
                "style",
                "display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px;justify-items:end",
            )
            .unwrap();
        let report = session
            .update()
            .expect("grid justify-items update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let grid_fragment =
            fragment_for_dom(&session.layout().fragments, grid).expect("grid container remains");

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, item)
                .expect("grid item remains")
                .boxes
                .border_box
                .origin
                .x,
            grid_fragment.boxes.content_box.origin.x + 40.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn grid_align_items_change_relayouts_auto_aligned_item_and_matches_fresh_render() {
        let source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px;align-items:start"><div id="item" style="width:20px;height:10px;justify-self:start;background:#112233"></div></div>"#;
        let expected_source = r#"<div id="grid" style="display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px;align-items:end"><div id="item" style="width:20px;height:10px;justify-self:start;background:#112233"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let grid = element_with_id(session.document(), "grid");
        let item = element_with_id(session.document(), "item");

        session
            .document_mut()
            .set_attribute(
                grid,
                "style",
                "display:grid;width:60px;grid-template-columns:60px;grid-template-rows:40px;align-items:end",
            )
            .unwrap();
        let report = session.update().expect("grid align-items update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let grid_fragment =
            fragment_for_dom(&session.layout().fragments, grid).expect("grid container remains");

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, item)
                .expect("grid item remains")
                .boxes
                .border_box
                .origin
                .y,
            grid_fragment.boxes.content_box.origin.y + 30.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn grid_item_explicit_to_auto_relayouts_parent_and_matches_fresh_render() {
        let source = r#"<div id="grid" style="display:grid;width:100px;grid-template-columns:40px 60px;grid-template-rows:20px"><div id="fixed" style="grid-row-start:1;grid-column-start:1;background:#112233"></div><div id="item" style="grid-row-start:1;grid-column-start:2;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="grid" style="display:grid;width:100px;grid-template-columns:40px 60px;grid-template-rows:20px"><div id="fixed" style="grid-row-start:1;grid-column-start:1;background:#112233"></div><div id="item" style="grid-row-start:auto;grid-column-start:auto;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let grid = element_with_id(session.document(), "grid");
        let item = element_with_id(session.document(), "item");

        session
            .document_mut()
            .set_attribute(
                item,
                "style",
                "grid-row-start:auto;grid-column-start:auto;background:#445566",
            )
            .unwrap();
        let report = session
            .update()
            .expect("grid explicit-to-auto update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let grid_x = fragment_for_dom(&session.layout().fragments, grid)
            .expect("grid container remains")
            .boxes
            .content_box
            .origin
            .x;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, item)
                .expect("auto-placed grid item remains")
                .boxes
                .border_box
                .origin
                .x,
            grid_x + 40.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn grid_item_placement_change_relayouts_parent_grid_and_matches_fresh_render() {
        let source = r#"<div id="grid" style="display:grid;width:100px;grid-template-columns:40px 60px;grid-template-rows:20px"><div id="item" style="grid-row-start:1;grid-column-start:1;background:#112233"></div></div>"#;
        let expected_source = r#"<div id="grid" style="display:grid;width:100px;grid-template-columns:40px 60px;grid-template-rows:20px"><div id="item" style="grid-row-start:1;grid-column-start:2;background:#112233"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let grid = element_with_id(session.document(), "grid");
        let item = element_with_id(session.document(), "item");

        session
            .document_mut()
            .set_attribute(
                item,
                "style",
                "grid-row-start:1;grid-column-start:2;background:#112233",
            )
            .unwrap();
        let report = session
            .update()
            .expect("grid item placement update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let grid_x = fragment_for_dom(&session.layout().fragments, grid)
            .expect("grid container remains")
            .boxes
            .content_box
            .origin
            .x;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, item)
                .expect("grid item remains")
                .boxes
                .border_box
                .origin
                .x,
            grid_x + 40.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn row_reverse_change_relayouts_items_from_the_main_end() {
        let source = r#"<div id="flex" style="display:flex;width:100px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:30px;height:10px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;flex-direction:row-reverse;width:100px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:30px;height:10px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");

        session
            .document_mut()
            .set_attribute(
                flex,
                "style",
                "display:flex;flex-direction:row-reverse;width:100px",
            )
            .unwrap();
        let report = session.update().expect("row-reverse update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let flex_x = fragment_for_dom(&session.layout().fragments, flex)
            .expect("flex container remains")
            .boxes
            .content_box
            .origin
            .x;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, first)
                .expect("first flex item remains")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 80.0
        );
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item remains")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 50.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn wrap_reverse_change_relayouts_lines_from_the_cross_end() {
        let source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px;height:60px;align-content:flex-start"><div id="first" style="width:60px;height:10px;background:#112233"></div><div id="second" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;flex-wrap:wrap-reverse;width:100px;height:60px;align-content:flex-start"><div id="first" style="width:60px;height:10px;background:#112233"></div><div id="second" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");

        session
            .document_mut()
            .set_attribute(
                flex,
                "style",
                "display:flex;flex-wrap:wrap-reverse;width:100px;height:60px;align-content:flex-start",
            )
            .unwrap();
        let report = session.update().expect("wrap-reverse update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let flex_y = fragment_for_dom(&session.layout().fragments, flex)
            .expect("wrapped flex container remains")
            .boxes
            .content_box
            .origin
            .y;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, first)
                .expect("first wrapped item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 50.0
        );
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second wrapped item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 30.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn wrapped_auto_height_transition_remeasures_and_stretches_the_item_line() {
        let source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px;height:60px"><div id="first" style="width:60px;height:10px;background:#112233"><div style="height:10px"></div></div><div id="second" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px;height:60px"><div id="first" style="width:60px;height:auto;background:#112233"><div style="height:10px"></div></div><div id="second" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");

        session
            .document_mut()
            .set_attribute(first, "style", "width:60px;height:auto;background:#112233")
            .unwrap();
        let report = session
            .update()
            .expect("wrapped auto-height update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let flex_y = fragment_for_dom(&session.layout().fragments, flex)
            .expect("wrapped flex container remains")
            .boxes
            .content_box
            .origin
            .y;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, first)
                .expect("remeasured wrapped item remains")
                .boxes
                .border_box
                .size
                .height,
            25.0
        );
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second wrapped item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 25.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn align_content_change_relayouts_wrapped_lines_in_definite_height() {
        let source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px;height:60px;align-content:flex-start"><div id="a" style="width:60px;height:10px;background:#112233"></div><div id="b" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px;height:60px;align-content:flex-end"><div id="a" style="width:60px;height:10px;background:#112233"></div><div id="b" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let second = element_with_id(session.document(), "b");

        session
            .document_mut()
            .set_attribute(
                flex,
                "style",
                "display:flex;flex-wrap:wrap;width:100px;height:60px;align-content:flex-end",
            )
            .unwrap();
        let report = session.update().expect("align-content update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let flex_y = fragment_for_dom(&session.layout().fragments, flex)
            .expect("wrapped flex container remains")
            .boxes
            .content_box
            .origin
            .y;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second wrapped item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 40.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn flex_wrap_change_relayouts_the_container_into_multiple_lines() {
        let source = r#"<div id="flex" style="display:flex;width:100px"><div id="a" style="width:60px;height:10px;background:#112233"></div><div id="b" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px"><div id="a" style="width:60px;height:10px;background:#112233"></div><div id="b" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let second = element_with_id(session.document(), "b");

        session
            .document_mut()
            .set_attribute(flex, "style", "display:flex;flex-wrap:wrap;width:100px")
            .unwrap();
        let report = session.update().expect("flex-wrap update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let flex_y = fragment_for_dom(&session.layout().fragments, flex)
            .expect("wrapped flex container remains")
            .boxes
            .content_box
            .origin
            .y;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second wrapped item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 10.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn row_gap_change_relayouts_a_wrapped_flex_container() {
        let source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px"><div id="a" style="width:60px;height:10px;background:#112233"></div><div id="b" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;flex-wrap:wrap;width:100px;row-gap:7px"><div id="a" style="width:60px;height:10px;background:#112233"></div><div id="b" style="width:60px;height:20px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let second = element_with_id(session.document(), "b");

        session
            .document_mut()
            .set_attribute(
                flex,
                "style",
                "display:flex;flex-wrap:wrap;width:100px;row-gap:7px",
            )
            .unwrap();
        let report = session.update().expect("row-gap update succeeds");
        let expected = render_ok(expected_source, deterministic_options());
        let flex_y = fragment_for_dom(&session.layout().fragments, flex)
            .expect("wrapped flex container remains")
            .boxes
            .content_box
            .origin
            .y;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second wrapped item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 17.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn auto_height_stretch_transition_relayouts_the_parent_flex_row() {
        let source = r#"<div id="flex" style="display:flex;width:100px;height:60px"><div id="first" style="width:20px;height:10px;background:#112233"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;width:100px;height:60px"><div id="first" style="width:20px;height:auto;background:#112233"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let first = element_with_id(session.document(), "first");

        session
            .document_mut()
            .set_attribute(first, "style", "width:20px;height:auto;background:#112233")
            .unwrap();
        let report = session
            .update()
            .expect("auto-height stretch update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, first)
                .expect("stretched flex item remains")
                .boxes
                .border_box
                .size
                .height,
            60.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn align_self_change_relayouts_the_parent_flex_row() {
        let source = r#"<div id="flex" style="display:flex;width:100px;height:60px;align-items:center"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:20px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;width:100px;height:60px;align-items:center"><div id="first" style="width:20px;height:10px;align-self:flex-end;background:#112233"></div><div id="second" style="width:20px;height:20px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");
        let flex_y = fragment_for_dom(&session.layout().fragments, flex)
            .expect("flex container exists")
            .boxes
            .content_box
            .origin
            .y;

        session
            .document_mut()
            .set_attribute(
                first,
                "style",
                "width:20px;height:10px;align-self:flex-end;background:#112233",
            )
            .unwrap();
        let report = session.update().expect("align-self update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, first)
                .expect("first flex item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 50.0
        );
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 20.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn align_items_change_relayouts_the_flex_container() {
        let source = r#"<div id="flex" style="display:flex;width:100px;height:60px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:20px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;width:100px;height:60px;align-items:center"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:20px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");
        let flex_y = fragment_for_dom(&session.layout().fragments, flex)
            .expect("flex container exists")
            .boxes
            .content_box
            .origin
            .y;

        session
            .document_mut()
            .set_attribute(
                flex,
                "style",
                "display:flex;width:100px;height:60px;align-items:center",
            )
            .unwrap();
        let report = session.update().expect("align-items update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, first)
                .expect("first flex item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 25.0
        );
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item remains")
                .boxes
                .border_box
                .origin
                .y,
            flex_y + 20.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn column_gap_change_relayouts_the_flex_container() {
        let source = r#"<div id="flex" style="display:flex;width:100px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:10px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;width:100px;column-gap:10px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:10px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let second = element_with_id(session.document(), "second");
        let flex_x = fragment_for_dom(&session.layout().fragments, flex)
            .expect("flex container exists")
            .boxes
            .content_box
            .origin
            .x;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item exists")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 20.0
        );

        session
            .document_mut()
            .set_attribute(flex, "style", "display:flex;width:100px;column-gap:10px")
            .unwrap();
        let report = session.update().expect("column-gap update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item remains")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 30.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn justify_content_change_relayouts_the_flex_container() {
        let source = r#"<div id="flex" style="display:flex;width:100px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:10px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;width:100px;justify-content:center"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:10px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");
        let flex_x = fragment_for_dom(&session.layout().fragments, flex)
            .expect("flex container exists")
            .boxes
            .content_box
            .origin
            .x;

        session
            .document_mut()
            .set_attribute(
                flex,
                "style",
                "display:flex;width:100px;justify-content:center",
            )
            .unwrap();
        let report = session.update().expect("justify-content update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, first)
                .expect("first flex item remains")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 30.0
        );
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item remains")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 50.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn flex_factor_change_relayouts_the_parent_row() {
        let source = r#"<div id="flex" style="display:flex;width:100px"><div id="first" style="width:20px;height:10px;background:#112233"></div><div id="second" style="width:20px;height:10px;background:#445566"></div></div>"#;
        let expected_source = r#"<div id="flex" style="display:flex;width:100px"><div id="first" style="width:20px;height:10px;flex-grow:1;background:#112233"></div><div id="second" style="width:20px;height:10px;background:#445566"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let flex = element_with_id(session.document(), "flex");
        let first = element_with_id(session.document(), "first");
        let second = element_with_id(session.document(), "second");
        let flex_x = fragment_for_dom(&session.layout().fragments, flex)
            .expect("flex container exists")
            .boxes
            .content_box
            .origin
            .x;

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item exists")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 20.0
        );

        session
            .document_mut()
            .set_attribute(
                first,
                "style",
                "width:20px;height:10px;flex-grow:1;background:#112233",
            )
            .unwrap();
        let report = session.update().expect("flex factor update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(
            fragment_for_dom(&session.layout().fragments, second)
                .expect("second flex item remains")
                .boxes
                .border_box
                .origin
                .x,
            flex_x + 80.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
    }

    #[test]
    fn geometry_change_relayouts_without_rebuilding_layout_tree() {
        let mut session = session(
            "<div style=\"width:80px;height:20px;background:#112233\">Rarog</div>",
            deterministic_options(),
        );
        let node = first_element(session.document());
        let layout_before = session.layout().tree.snapshot();

        session
            .document_mut()
            .set_attribute(node, "style", "width:96px;height:20px;background:#445566")
            .unwrap();
        let report = session.update().expect("incremental update succeeds");

        assert_eq!(report.mode, IncrementalMode::SubtreeRelayout);
        assert_eq!(session.layout().tree.snapshot(), layout_before);
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, node)
                .expect("updated fragment exists")
                .boxes
                .content_box
                .size
                .width,
            96.0
        );
        assert!(session.dirty_state().is_clean());
    }

    #[test]
    fn vertical_geometry_change_reflows_ancestors_and_following_siblings() {
        let source = "<div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"outer\" style=\"padding:2px;background:#112233\"><div id=\"target\" style=\"height:20px\"></div></div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let expected_source = "<div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"outer\" style=\"padding:2px;background:#112233\"><div id=\"target\" style=\"height:32px\"></div></div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let mut session = session(source, deterministic_options());
        let target = element_with_id(session.document(), "target");
        let before = element_with_id(session.document(), "before");
        let after = element_with_id(session.document(), "after");
        let layout_before = session.layout().tree.snapshot();
        let before_fragment_id = fragment_for_dom(&session.layout().fragments, before)
            .expect("before fragment exists")
            .id;

        session
            .document_mut()
            .set_attribute(target, "style", "height:32px")
            .unwrap();

        let report = session.update().expect("incremental update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert_eq!(session.layout().tree.snapshot(), layout_before);
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, before)
                .expect("before fragment remains")
                .id,
            before_fragment_id
        );
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, after)
                .expect("after fragment exists")
                .boxes
                .margin_box
                .origin
                .y,
            49.0
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert!(!session.damage().rects.is_empty());
    }

    #[test]
    fn character_data_change_reflows_existing_text_without_full_rebuild() {
        let source = "<div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"target\" style=\"width:48px;background:#112233\">one</div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let expected_source = "<div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"target\" style=\"width:48px;background:#112233\">one two three four</div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let mut session = session(source, deterministic_options());
        let before = element_with_id(session.document(), "before");
        let target = element_with_id(session.document(), "target");
        let text = *session
            .document()
            .children(target)
            .and_then(|children| children.first())
            .expect("target contains a text node");
        let before_fragment_id = fragment_for_dom(&session.layout().fragments, before)
            .expect("before fragment exists")
            .id;
        let layout_node_count = session.layout().tree.node_count();

        session
            .document_mut()
            .set_text(text, "one two three four")
            .unwrap();
        let report = session.update().expect("incremental text update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert_eq!(report.patched_nodes, 1);
        assert_eq!(session.layout().tree.node_count(), layout_node_count);
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, before)
                .expect("unaffected prefix fragment remains")
                .id,
            before_fragment_id
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert!(!session.damage().rects.is_empty());
    }

    #[test]
    fn character_data_and_paint_only_style_update_share_flow_relayout() {
        let source = "<div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"target\" style=\"width:48px;background:#112233\">one</div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let expected_source = "<div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"target\" style=\"width:48px;background:#778899\">one two three four</div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let mut session = session(source, deterministic_options());
        let target = element_with_id(session.document(), "target");
        let text = *session
            .document()
            .children(target)
            .and_then(|children| children.first())
            .expect("target contains a text node");

        session
            .document_mut()
            .set_text(text, "one two three four")
            .unwrap();
        session
            .document_mut()
            .set_attribute(target, "style", "width:48px;background:#778899")
            .unwrap();

        let report = session.update().expect("mixed incremental update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert_eq!(report.patched_nodes, 2);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert!(!session.damage().rects.is_empty());
    }

    #[test]
    fn character_data_and_geometry_style_update_share_retained_flow_relayout() {
        let source = "<div id=\"target\" style=\"width:48px;background:#112233\">one</div>";
        let expected_source =
            "<div id=\"target\" style=\"width:72px;background:#778899\">one two three four</div>";
        let mut session = session(source, deterministic_options());
        let target = element_with_id(session.document(), "target");
        let text = *session
            .document()
            .children(target)
            .and_then(|children| children.first())
            .expect("target contains a text node");

        session
            .document_mut()
            .set_text(text, "one two three four")
            .unwrap();
        session
            .document_mut()
            .set_attribute(target, "style", "width:72px;background:#778899")
            .unwrap();

        let report = session
            .update()
            .expect("mixed retained-flow update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn style_element_character_data_revalidates_retained_layout() {
        let mut session = session(
            "<style>#target { background:#112233; }</style><div id=\"target\" style=\"height:20px\"></div>",
            deterministic_options(),
        );
        let mut stack = vec![session.document().root()];
        let mut style_text = None;
        while let Some(node) = stack.pop() {
            if session
                .document()
                .node(node)
                .is_some_and(|node| matches!(node.kind, NodeKind::Text(_)))
                && node_is_within_style_element(session.document(), node)
            {
                style_text = Some(node);
                break;
            }
            stack.extend_from_slice(session.document().children(node).unwrap_or(&[]));
        }
        let style_text = style_text.expect("fixture contains style text");

        session
            .document_mut()
            .set_text(style_text, "#target { background:#445566; }")
            .unwrap();
        let report = session.update().expect("stylesheet text update succeeds");

        assert_eq!(report.mode, IncrementalMode::PaintOnlyReuse);
        assert!(report.retained_display_list);
    }

    #[test]
    fn child_added_reflows_retained_layout_subtree() {
        let source = "<style>#parent > div:last-child { height:12px; background:#112233; }</style><div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"parent\"><div id=\"first\"></div></div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let expected_source = "<style>#parent > div:last-child { height:12px; background:#112233; }</style><div id=\"before\" style=\"height:5px;background:#eeeeee\"></div><div id=\"parent\"><div id=\"first\"></div><div></div></div><div id=\"after\" style=\"height:10px;background:#445566\"></div>";
        let mut session = session(source, deterministic_options());
        let parent = element_with_id(session.document(), "parent");
        let first = element_with_id(session.document(), "first");
        let parent_layout_id = layout_id_for_dom(&session.layout().tree.root, parent).unwrap();
        let first_layout_id = layout_id_for_dom(&session.layout().tree.root, first).unwrap();

        let added = session
            .document_mut()
            .append_new(
                parent,
                NodeKind::Element(rarog_dom::ElementData::html("div")),
            )
            .unwrap();

        let report = session
            .update()
            .expect("append-only structural reflow succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert_eq!(report.patched_nodes, 1);
        assert!(report.retained_display_list);
        assert!(!report.styles_rebuilt);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout_id)
        );
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, first),
            Some(first_layout_id)
        );
        assert!(layout_id_for_dom(&session.layout().tree.root, added).is_some());
        assert_eq!(session.styles(), &expected.styles);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert!(!session.damage().rects.is_empty());
    }

    #[test]
    fn ordinary_structural_change_reuses_existing_style_set() {
        let source =
            "<style>.card { background:#112233; }</style><div id=\"parent\" class=\"card\"></div>";
        let expected_source = "<style>.card { background:#112233; }</style><div id=\"parent\" class=\"card\"><span></span></div>";
        let mut session = session(source, deterministic_options());
        let parent = element_with_id(session.document(), "parent");

        session
            .document_mut()
            .append_new(
                parent,
                NodeKind::Element(rarog_dom::ElementData::html("span")),
            )
            .unwrap();
        let report = session.update().expect("structural update succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert!(!report.styles_rebuilt);
        assert_eq!(session.styles(), &expected.styles);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn stylesheet_text_paint_change_revalidates_retained_layout() {
        let source = r#"<style id="sheet">#target { width:80px;height:20px;background:#112233; }</style><div id="target">R</div>"#;
        let expected_source = r#"<style id="sheet">#target { width:80px;height:20px;background:#445566; }</style><div id="target">R</div>"#;
        let mut session = session(source, deterministic_options());
        let sheet = element_with_id(session.document(), "sheet");
        let target = element_with_id(session.document(), "target");
        let text = *session
            .document()
            .children(sheet)
            .and_then(|children| children.first())
            .expect("style element contains text");
        let target_layout = layout_id_for_dom(&session.layout().tree.root, target).unwrap();

        session
            .document_mut()
            .set_text(
                text,
                "#target { width:80px;height:20px;background:#445566; }",
            )
            .unwrap();
        let report = session
            .update()
            .expect("stylesheet paint revalidation succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::PaintOnlyReuse);
        assert!(report.retained_display_list);
        assert!(report.styles_rebuilt);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, target),
            Some(target_layout)
        );
        assert_eq!(session.styles(), &expected.styles);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn stylesheet_text_geometry_change_uses_retained_flow_relayout() {
        let source = r#"<style id="sheet">#target { height:20px;background:#112233; }</style><div id="target"></div><div id="after" style="height:10px;background:#445566"></div>"#;
        let expected_source = r#"<style id="sheet">#target { height:32px;background:#112233; }</style><div id="target"></div><div id="after" style="height:10px;background:#445566"></div>"#;
        let mut session = session(source, deterministic_options());
        let sheet = element_with_id(session.document(), "sheet");
        let target = element_with_id(session.document(), "target");
        let text = *session
            .document()
            .children(sheet)
            .and_then(|children| children.first())
            .expect("style element contains text");
        let target_layout = layout_id_for_dom(&session.layout().tree.root, target).unwrap();

        session
            .document_mut()
            .set_text(text, "#target { height:32px;background:#112233; }")
            .unwrap();
        let report = session
            .update()
            .expect("stylesheet geometry revalidation succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert!(report.styles_rebuilt);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, target),
            Some(target_layout)
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn stylesheet_visibility_boundary_change_refreshes_retained_parent() {
        let source = r#"<style id="sheet">#target { display:block;height:20px;background:#112233; }</style><div id="before" style="height:5px"></div><div id="parent"><div id="target"></div></div>"#;
        let expected_source = r#"<style id="sheet">#target { display:none;height:20px;background:#112233; }</style><div id="before" style="height:5px"></div><div id="parent"><div id="target"></div></div>"#;
        let mut session = session(source, deterministic_options());
        let sheet = element_with_id(session.document(), "sheet");
        let parent = element_with_id(session.document(), "parent");
        let target = element_with_id(session.document(), "target");
        let parent_layout = layout_id_for_dom(&session.layout().tree.root, parent).unwrap();
        let text = *session
            .document()
            .children(sheet)
            .and_then(|children| children.first())
            .expect("style element contains text");

        session
            .document_mut()
            .set_text(
                text,
                "#target { display:none;height:20px;background:#112233; }",
            )
            .unwrap();
        let report = session
            .update()
            .expect("stylesheet boundary refresh succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert!(report.styles_rebuilt);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout)
        );
        assert!(layout_id_for_dom(&session.layout().tree.root, target).is_none());
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn direct_visibility_boundary_changes_refresh_retained_parent() {
        let source = r#"<div id="before" style="height:5px;background:#eeeeee"></div><div id="parent"><div id="target" style="height:12px;background:#112233"></div></div><div id="after" style="height:10px;background:#445566"></div>"#;
        let hidden_source = r#"<div id="before" style="height:5px;background:#eeeeee"></div><div id="parent"><div id="target" style="display:none;height:12px;background:#112233"></div></div><div id="after" style="height:10px;background:#445566"></div>"#;
        let mut session = session(source, deterministic_options());
        let before = element_with_id(session.document(), "before");
        let parent = element_with_id(session.document(), "parent");
        let target = element_with_id(session.document(), "target");
        let parent_layout = layout_id_for_dom(&session.layout().tree.root, parent).unwrap();
        let before_fragment = fragment_for_dom(&session.layout().fragments, before)
            .expect("prefix fragment exists")
            .id;

        session
            .document_mut()
            .set_attribute(
                target,
                "style",
                "display:none;height:12px;background:#112233",
            )
            .unwrap();
        let hide_report = session.update().expect("hide refresh succeeds");
        let hidden = render_ok(hidden_source, deterministic_options());

        assert_eq!(hide_report.mode, IncrementalMode::FlowRelayout);
        assert!(hide_report.retained_display_list);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout)
        );
        assert!(layout_id_for_dom(&session.layout().tree.root, target).is_none());
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, before)
                .expect("prefix fragment remains")
                .id,
            before_fragment
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            hidden.framebuffer.stable_hash64()
        );

        session
            .document_mut()
            .set_attribute(target, "style", "height:12px;background:#112233")
            .unwrap();
        let show_report = session.update().expect("show refresh succeeds");
        let visible = render_ok(source, deterministic_options());

        assert_eq!(show_report.mode, IncrementalMode::FlowRelayout);
        assert!(show_report.retained_display_list);
        assert!(layout_id_for_dom(&session.layout().tree.root, target).is_some());
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout)
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            visible.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn display_role_and_bfc_changes_refresh_retained_parent() {
        let source = r#"<div id="parent"><div id="target" style="display:block;background:#112233">R</div><span id="sibling">S</span></div>"#;
        let inline_source = r#"<div id="parent"><div id="target" style="display:inline;background:#112233">R</div><span id="sibling">S</span></div>"#;
        let flow_root_source = r#"<div id="parent"><div id="target" style="display:flow-root;background:#112233">R</div><span id="sibling">S</span></div>"#;
        let mut session = session(source, deterministic_options());
        let parent = element_with_id(session.document(), "parent");
        let target = element_with_id(session.document(), "target");
        let parent_layout = layout_id_for_dom(&session.layout().tree.root, parent).unwrap();

        session
            .document_mut()
            .set_attribute(target, "style", "display:inline;background:#112233")
            .unwrap();
        let inline_report = session.update().expect("inline-role refresh succeeds");
        let inline = render_ok(inline_source, deterministic_options());

        assert_eq!(inline_report.mode, IncrementalMode::FlowRelayout);
        assert!(inline_report.retained_display_list);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout)
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            inline.framebuffer.stable_hash64()
        );

        session
            .document_mut()
            .set_attribute(target, "style", "display:flow-root;background:#112233")
            .unwrap();
        let bfc_report = session.update().expect("BFC refresh succeeds");
        let flow_root = render_ok(flow_root_source, deterministic_options());

        assert_eq!(bfc_report.mode, IncrementalMode::FlowRelayout);
        assert!(bfc_report.retained_display_list);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout)
        );
        assert_eq!(
            session.framebuffer().stable_hash64(),
            flow_root.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn inserting_style_subtree_rebuilds_style_sources() {
        let source = "<div id=\"parent\" style=\"height:20px\"></div>";
        let expected_source = "<div id=\"parent\" style=\"height:20px\"><style>#parent { background:#445566; }</style></div>";
        let mut session = session(source, deterministic_options());
        let parent = element_with_id(session.document(), "parent");
        let style = session
            .document_mut()
            .append_new(
                parent,
                NodeKind::Element(rarog_dom::ElementData::html("style")),
            )
            .unwrap();
        session
            .document_mut()
            .append_new(
                style,
                NodeKind::Text("#parent { background:#445566; }".into()),
            )
            .unwrap();

        let report = session.update().expect("style insertion succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert!(report.retained_display_list);
        assert!(report.styles_rebuilt);
        assert_eq!(session.styles(), &expected.styles);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn reparent_reflows_both_retained_parents() {
        let source = r#"<style>#from > span:last-child { height:7px;background:#112233; } #to > span:last-child { height:12px;background:#445566; }</style><div id="from"><span id="child">R</span></div><div id="to"><span id="existing">E</span></div>"#;
        let expected_source = r#"<style>#from > span:last-child { height:7px;background:#112233; } #to > span:last-child { height:12px;background:#445566; }</style><div id="from"></div><div id="to"><span id="existing">E</span><span id="child">R</span></div>"#;
        let mut session = session(source, deterministic_options());
        let from = element_with_id(session.document(), "from");
        let to = element_with_id(session.document(), "to");
        let child = element_with_id(session.document(), "child");
        let existing = element_with_id(session.document(), "existing");
        let from_layout = layout_id_for_dom(&session.layout().tree.root, from).unwrap();
        let to_layout = layout_id_for_dom(&session.layout().tree.root, to).unwrap();
        let child_layout = layout_id_for_dom(&session.layout().tree.root, child).unwrap();
        let existing_layout = layout_id_for_dom(&session.layout().tree.root, existing).unwrap();

        session.document_mut().append_child(to, child).unwrap();
        let report = session.update().expect("reparent reflow succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert_eq!(report.patched_nodes, 2);
        assert!(report.retained_display_list);
        assert!(!report.styles_rebuilt);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, from),
            Some(from_layout)
        );
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, to),
            Some(to_layout)
        );
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, child),
            Some(child_layout)
        );
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, existing),
            Some(existing_layout)
        );
        assert_eq!(session.styles(), &expected.styles);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn detach_reflows_retained_old_parent() {
        let source = r#"<div id="parent"><span id="child" style="height:12px;background:#112233">R</span></div><div style="height:10px;background:#445566"></div>"#;
        let expected_source =
            r#"<div id="parent"></div><div style="height:10px;background:#445566"></div>"#;
        let mut session = session(source, deterministic_options());
        let parent = element_with_id(session.document(), "parent");
        let child = element_with_id(session.document(), "child");
        let parent_layout = layout_id_for_dom(&session.layout().tree.root, parent).unwrap();

        session.document_mut().detach(child).unwrap();
        let report = session.update().expect("detach reflow succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert_eq!(report.patched_nodes, 1);
        assert!(report.retained_display_list);
        assert!(!report.styles_rebuilt);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout)
        );
        assert!(layout_id_for_dom(&session.layout().tree.root, child).is_none());
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
    }

    #[test]
    fn detached_created_subtree_attaches_through_retained_parent() {
        let source = r#"<div id="before" style="height:5px;background:#eeeeee"></div><div id="parent"></div><div id="after" style="height:10px;background:#445566"></div>"#;
        let expected_source = r#"<div id="before" style="height:5px;background:#eeeeee"></div><div id="parent"><section id="card" style="height:12px;background:#112233"><span id="label">R</span></section></div><div id="after" style="height:10px;background:#445566"></div>"#;
        let mut session = session(source, deterministic_options());
        let before = element_with_id(session.document(), "before");
        let parent = element_with_id(session.document(), "parent");
        let parent_layout = layout_id_for_dom(&session.layout().tree.root, parent).unwrap();
        let before_fragment = fragment_for_dom(&session.layout().fragments, before)
            .expect("retained prefix fragment exists")
            .id;

        let card = session
            .document_mut()
            .create_node(NodeKind::Element(rarog_dom::ElementData::html("section")))
            .unwrap();
        session
            .document_mut()
            .set_attribute(card, "id", "card")
            .unwrap();
        session
            .document_mut()
            .set_attribute(card, "style", "height:12px;background:#112233")
            .unwrap();
        let label = session
            .document_mut()
            .create_node(NodeKind::Element(rarog_dom::ElementData::html("span")))
            .unwrap();
        session
            .document_mut()
            .set_attribute(label, "id", "label")
            .unwrap();
        let text = session
            .document_mut()
            .create_node(NodeKind::Text("R".into()))
            .unwrap();
        session.document_mut().append_child(label, text).unwrap();
        session.document_mut().append_child(card, label).unwrap();
        session.document_mut().append_child(parent, card).unwrap();

        let report = session.update().expect("detached subtree attach succeeds");
        let expected = render_ok(expected_source, deterministic_options());

        assert_eq!(report.mode, IncrementalMode::FlowRelayout);
        assert_eq!(report.patched_nodes, 1);
        assert!(report.retained_display_list);
        assert!(!report.styles_rebuilt);
        assert_eq!(
            layout_id_for_dom(&session.layout().tree.root, parent),
            Some(parent_layout)
        );
        assert!(layout_id_for_dom(&session.layout().tree.root, card).is_some());
        assert!(layout_id_for_dom(&session.layout().tree.root, label).is_some());
        assert!(layout_id_for_dom(&session.layout().tree.root, text).is_some());
        assert_eq!(
            fragment_for_dom(&session.layout().fragments, before)
                .expect("retained prefix fragment remains")
                .id,
            before_fragment
        );
        assert_eq!(session.styles(), &expected.styles);
        assert_eq!(
            session.framebuffer().stable_hash64(),
            expected.framebuffer.stable_hash64()
        );
        assert!(!session.damage().rects.is_empty());
    }

    #[test]
    fn unrelated_attribute_change_does_not_rebuild_render_state() {
        let mut session = session(
            "<div style=\"width:80px;height:20px;background:#112233\">Rarog</div>",
            deterministic_options(),
        );
        let node = first_element(session.document());
        let framebuffer_before = session.framebuffer().stable_hash64();

        session
            .document_mut()
            .set_attribute(node, "title", "bootstrap metadata")
            .unwrap();
        let report = session.update().expect("incremental update succeeds");

        assert_eq!(report.mode, IncrementalMode::Unchanged);
        assert_eq!(session.framebuffer().stable_hash64(), framebuffer_before);
        assert!(session.damage().rects.is_empty());
    }

    #[test]
    fn deterministic_render_snapshot_and_hash() {
        let first = render_ok(DETERMINISTIC_FIXTURE, deterministic_options());
        let second = render_ok(DETERMINISTIC_FIXTURE, deterministic_options());

        assert_eq!(first.document.snapshot(), second.document.snapshot());
        assert_eq!(first.styles.snapshot(), second.styles.snapshot());
        assert_eq!(
            first.layout.tree.style_snapshot(),
            second.layout.tree.style_snapshot()
        );
        assert_eq!(first.layout.tree.snapshot(), second.layout.tree.snapshot());
        assert_eq!(
            first.layout.fragments.snapshot(),
            second.layout.fragments.snapshot()
        );
        assert_eq!(
            first.display_list.snapshot(),
            second.display_list.snapshot()
        );
        assert_eq!(
            first.framebuffer.stable_hash64(),
            second.framebuffer.stable_hash64()
        );
        assert_eq!(
            first.deterministic_signature_hash(),
            second.deterministic_signature_hash()
        );

        // The stylesheet snapshot includes the user-agent weights for headings and emphasis.
        assert_eq!(
            first.framebuffer.stable_hash64(),
            11_109_257_220_101_835_114
        );
        // The stylesheet snapshot includes the combined user-agent defaults.
        assert_eq!(
            first.deterministic_signature_hash(),
            14_503_901_261_560_600_743
        );
    }
}

#[cfg(test)]
mod render_boundary_hardening_tests {
    use super::*;

    #[test]
    fn non_finite_viewport_is_rejected_before_render_work() {
        for viewport in [
            Size {
                width: f32::NAN,
                height: 100.0,
            },
            Size {
                width: 100.0,
                height: f32::INFINITY,
            },
        ] {
            assert!(matches!(
                render_html(
                    "<div>x</div>",
                    RenderOptions {
                        viewport,
                        background: Color::WHITE,
                    },
                ),
                Err(RenderError::InvalidViewportSize)
            ));
        }
    }

    #[test]
    fn negative_viewport_is_rejected() {
        let result = render_html(
            "<div>x</div>",
            RenderOptions {
                viewport: Size {
                    width: -1.0,
                    height: 100.0,
                },
                background: Color::WHITE,
            },
        );
        assert!(matches!(result, Err(RenderError::InvalidViewportSize)));
    }

    fn body_node(session: &RenderSession) -> NodeId {
        let mut stack = vec![session.document().root()];
        while let Some(node) = stack.pop() {
            let current = session.document().node(node).expect("live DOM node");
            if matches!(
                &current.kind,
                NodeKind::Element(element) if element.tag_name.as_str() == "body"
            ) {
                return node;
            }
            if let Some(children) = session.document().children(node) {
                stack.extend(children.iter().rev().copied());
            }
        }
        panic!("parsed document must contain a body element");
    }

    fn append_painted_block(session: &mut RenderSession, parent: NodeId) {
        let child = session
            .document_mut()
            .append_new(
                parent,
                NodeKind::Element(rarog_dom::ElementData::html("div")),
            )
            .unwrap();
        session
            .document_mut()
            .set_attribute(child, "style", "height:10px;background:#112233")
            .unwrap();
    }

    #[test]
    fn incremental_fragment_limit_failure_preserves_retained_state_and_mutations() {
        let mut session = RenderSession::new(
            "<div style=\"height:10px\"></div>",
            RenderOptions::default(),
        )
        .unwrap();
        let body = body_node(&session);
        let tree_before = session.layout().tree.snapshot();
        let fragments_before = session.layout().fragments.snapshot();
        let display_before = session.display_list().snapshot();
        let framebuffer_before = session.framebuffer().stable_hash64();
        let generation_before = session.dirty_state().through_generation();
        let retained_fragments = session.layout().fragments.fragment_count();

        session.limits.max_fragments = retained_fragments;
        append_painted_block(&mut session, body);

        let error = session.update().unwrap_err();
        assert!(matches!(error, RenderError::FragmentLimitExceeded { .. }));
        assert_eq!(session.layout().tree.snapshot(), tree_before);
        assert_eq!(session.layout().fragments.snapshot(), fragments_before);
        assert_eq!(session.display_list().snapshot(), display_before);
        assert_eq!(session.framebuffer().stable_hash64(), framebuffer_before);
        assert_eq!(
            session.dirty_state().through_generation(),
            generation_before
        );
        assert!(session.dirty_state().is_clean());

        session.limits.max_fragments = DEFAULT_MAX_FRAGMENTS;
        let report = session
            .update()
            .expect("retained mutation remains retryable");
        assert_ne!(report.mode, IncrementalMode::Unchanged);
        assert!(session.layout().fragments.fragment_count() > retained_fragments);
    }

    #[test]
    fn incremental_display_limit_failure_preserves_retained_state_and_mutations() {
        let mut session = RenderSession::new(
            "<div style=\"height:10px\"></div>",
            RenderOptions::default(),
        )
        .unwrap();
        let body = body_node(&session);
        let tree_before = session.layout().tree.snapshot();
        let fragments_before = session.layout().fragments.snapshot();
        let display_before = session.display_list().snapshot();
        let framebuffer_before = session.framebuffer().stable_hash64();
        let generation_before = session.dirty_state().through_generation();
        let retained_commands = session.display_list().len();

        session.limits.max_display_commands = retained_commands;
        append_painted_block(&mut session, body);

        let error = session.update().unwrap_err();
        assert!(matches!(
            error,
            RenderError::DisplayCommandLimitExceeded { .. }
        ));
        assert_eq!(session.layout().tree.snapshot(), tree_before);
        assert_eq!(session.layout().fragments.snapshot(), fragments_before);
        assert_eq!(session.display_list().snapshot(), display_before);
        assert_eq!(session.framebuffer().stable_hash64(), framebuffer_before);
        assert_eq!(
            session.dirty_state().through_generation(),
            generation_before
        );
        assert!(session.dirty_state().is_clean());

        session.limits.max_display_commands = DEFAULT_MAX_DISPLAY_COMMANDS;
        let report = session
            .update()
            .expect("retained mutation remains retryable");
        assert_ne!(report.mode, IncrementalMode::Unchanged);
        assert!(session.display_list().len() > retained_commands);
    }
}
