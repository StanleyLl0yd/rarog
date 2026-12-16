mod selector;
mod syntax;

pub use selector::{
    AttributeCase, AttributeComparison, AttributeOperator, AttributeSelector, Combinator,
    CompoundSelector, PseudoClass, Selector, parse_selector,
};

use rarog_dom::{Document, DocumentMode, MutationKind, Namespace, NodeId, NodeKind};
use rarog_types::Color;
use std::collections::{BTreeMap, BTreeSet};

const MAX_FONT_SIZE_PX: f32 = 512.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeSizes {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl EdgeSizes {
    pub const ZERO: Self = Self {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    pub fn all(value: f32) -> Self {
        Self::new(value, value, value, value)
    }

    pub fn horizontal(self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(self) -> f32 {
        self.top + self.bottom
    }

    pub fn non_negative(self) -> Self {
        Self::new(
            self.top.max(0.0),
            self.right.max(0.0),
            self.bottom.max(0.0),
            self.left.max(0.0),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalAlign {
    Baseline,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JustifyContent {
    Normal,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignItems {
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignSelf {
    Auto,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JustifySelf {
    Auto,
    Stretch,
    Start,
    End,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JustifyItems {
    Normal,
    Stretch,
    Start,
    End,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignContent {
    Normal,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
}

pub const MAX_EXPLICIT_GRID_TRACKS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridTrackSize {
    Fixed(f32),
    Auto,
    Fraction(f32),
    MinContent,
    MaxContent,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridTrackList {
    tracks: [GridTrackSize; MAX_EXPLICIT_GRID_TRACKS],
    len: u8,
}

impl Default for GridTrackList {
    fn default() -> Self {
        Self {
            tracks: [GridTrackSize::Fixed(0.0); MAX_EXPLICIT_GRID_TRACKS],
            len: 0,
        }
    }
}

impl GridTrackList {
    pub fn from_sizes(sizes: &[f32]) -> Option<Self> {
        if sizes.len() > MAX_EXPLICIT_GRID_TRACKS
            || sizes.iter().any(|size| !size.is_finite() || *size < 0.0)
        {
            return None;
        }

        let mut result = Self::default();
        for (track, size) in result.tracks.iter_mut().zip(sizes.iter().copied()) {
            *track = GridTrackSize::Fixed(size);
        }
        result.len = sizes.len() as u8;
        Some(result)
    }

    pub fn from_tracks(tracks: &[GridTrackSize]) -> Option<Self> {
        if tracks.len() > MAX_EXPLICIT_GRID_TRACKS
            || tracks.iter().any(|track| {
                matches!(
                    track,
                    GridTrackSize::Fixed(size) | GridTrackSize::Fraction(size)
                        if !size.is_finite() || *size < 0.0
                )
            })
        {
            return None;
        }
        let mut result = Self::default();
        result.tracks[..tracks.len()].copy_from_slice(tracks);
        result.len = tracks.len() as u8;
        Some(result)
    }

    pub const fn len(self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[GridTrackSize] {
        &self.tracks[..self.len as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComputedStyle {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
    pub margin: EdgeSizes,
    pub border_width: EdgeSizes,
    pub padding: EdgeSizes,
    pub color: Color,
    pub font_size: f32,
    pub font_weight: f32,
    pub text_align: TextAlign,
    pub background: Color,
    pub border_color: Color,
    pub display_none: bool,
    pub display_inline: bool,
    pub display_flex: bool,
    pub display_grid: bool,
    pub grid_template_columns: GridTrackList,
    pub grid_template_rows: GridTrackList,
    pub grid_column_start: Option<u8>,
    pub grid_row_start: Option<u8>,
    pub grid_column_span: u8,
    pub grid_row_span: u8,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_self: AlignSelf,
    pub justify_self: JustifySelf,
    pub justify_items: JustifyItems,
    pub align_content: AlignContent,
    pub flex_wrap: FlexWrap,
    pub flex_direction: FlexDirection,
    pub row_gap: f32,
    pub column_gap: f32,
    pub establishes_bfc: bool,
    pub vertical_align: VerticalAlign,
    pub white_space: WhiteSpace,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            margin: EdgeSizes::ZERO,
            border_width: EdgeSizes::ZERO,
            padding: EdgeSizes::ZERO,
            color: Color::BLACK,
            font_size: 16.0,
            font_weight: 400.0,
            text_align: TextAlign::Left,
            background: Color::TRANSPARENT,
            border_color: Color::TRANSPARENT,
            display_none: false,
            display_inline: false,
            display_flex: false,
            display_grid: false,
            grid_template_columns: GridTrackList::default(),
            grid_template_rows: GridTrackList::default(),
            grid_column_start: None,
            grid_row_start: None,
            grid_column_span: 1,
            grid_row_span: 1,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            justify_content: JustifyContent::Normal,
            align_items: AlignItems::Stretch,
            align_self: AlignSelf::Auto,
            justify_self: JustifySelf::Auto,
            justify_items: JustifyItems::Normal,
            align_content: AlignContent::Normal,
            flex_wrap: FlexWrap::NoWrap,
            flex_direction: FlexDirection::Row,
            row_gap: 0.0,
            column_gap: 0.0,
            establishes_bfc: false,
            vertical_align: VerticalAlign::Baseline,
            white_space: WhiteSpace::Normal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StyleSourceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StyleOrigin {
    UserAgent,
    Author,
    Inline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CascadeLayer(pub u16);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyleSource {
    pub id: StyleSourceId,
    pub origin: StyleOrigin,
    pub layer: CascadeLayer,
    pub label: String,
}

impl StyleSource {
    pub fn user_agent() -> Self {
        Self {
            id: StyleSourceId(0),
            origin: StyleOrigin::UserAgent,
            layer: CascadeLayer(0),
            label: "rarog-user-agent".into(),
        }
    }

    pub fn author(id: u32, label: impl Into<String>) -> Self {
        Self {
            id: StyleSourceId(id),
            origin: StyleOrigin::Author,
            layer: CascadeLayer(0),
            label: label.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Specificity {
    pub ids: u16,
    pub classes: u16,
    pub types: u16,
}

impl Specificity {
    fn add(&mut self, other: Self) {
        self.ids = self.ids.saturating_add(other.ids);
        self.classes = self.classes.saturating_add(other.classes);
        self.types = self.types.saturating_add(other.types);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectorInvalidationKey {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: BTreeSet<String>,
    pub attributes: BTreeSet<String>,
}

impl SelectorInvalidationKey {
    pub fn depends_on_attribute(&self, name: &str) -> bool {
        match name {
            "id" => self.id.is_some(),
            "class" => !self.classes.is_empty(),
            _ => self.attributes.contains(name),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SelectorDependencyScope {
    SelfNode,
    Descendants,
    FollowingSiblings,
    SiblingSet,
    Document,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectorDependency {
    pub trigger: SelectorInvalidationKey,
    pub scope: SelectorDependencyScope,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectorInvalidationDependencies {
    entries: Vec<SelectorDependency>,
}

impl SelectorInvalidationDependencies {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, dependency: SelectorDependency) {
        if !self.entries.contains(&dependency) {
            self.entries.push(dependency);
        }
    }

    pub fn entries(&self) -> &[SelectorDependency] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn has_scope(&self, scope: SelectorDependencyScope) -> bool {
        self.entries
            .iter()
            .any(|dependency| dependency.scope == scope)
    }

    fn for_attribute<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a SelectorDependency> + 'a {
        self.entries.iter().filter(move |dependency| {
            dependency.scope != SelectorDependencyScope::Document
                && dependency.trigger.depends_on_attribute(name)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StyleSharingKey {
    pub mode: DocumentMode,
    pub namespace: String,
    pub tag_name: String,
    pub id: Option<String>,
    pub classes: BTreeSet<String>,
    pub inline_style: Option<String>,
}

pub fn style_sharing_key(document: &Document, node: NodeId) -> Option<StyleSharingKey> {
    let node = document.node(node)?;
    let NodeKind::Element(element) = &node.kind else {
        return None;
    };
    Some(StyleSharingKey {
        mode: document.mode(),
        namespace: element.namespace.as_str().to_owned(),
        tag_name: element.tag_name.as_str().to_owned(),
        id: element.attributes.get("id").cloned(),
        classes: element
            .attributes
            .get("class")
            .map(|value| value.split_ascii_whitespace().map(str::to_owned).collect())
            .unwrap_or_default(),
        inline_style: element.attributes.get("style").cloned(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PropertyId {
    Width,
    Height,
    MinWidth,
    MaxWidth,
    MinHeight,
    MaxHeight,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    BorderTopWidth,
    BorderRightWidth,
    BorderBottomWidth,
    BorderLeftWidth,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    Color,
    FontSize,
    FontWeight,
    TextAlign,
    BackgroundColor,
    BorderColor,
    Display,
    GridTemplateColumns,
    GridTemplateRows,
    GridColumnStart,
    GridRowStart,
    GridColumnSpan,
    GridRowSpan,
    FlexGrow,
    FlexShrink,
    JustifyContent,
    AlignItems,
    AlignSelf,
    JustifySelf,
    JustifyItems,
    AlignContent,
    FlexWrap,
    FlexDirection,
    RowGap,
    ColumnGap,
    VerticalAlign,
    WhiteSpace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WhiteSpace {
    #[default]
    Normal,
    Pre,
    PreWrap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayValue {
    Block,
    Inline,
    Flex,
    Grid,
    FlowRoot,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssWideKeyword {
    Initial,
    Inherit,
    Unset,
    Revert,
    RevertLayer,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PropertyValue {
    Length(f32),
    FontSizeScale(f32),
    Bolder,
    Lighter,
    Auto,
    NoneKeyword,
    Color(Color),
    Display(DisplayValue),
    GridTracks(GridTrackList),
    GridLineStart(Option<u8>),
    GridSpan(u8),
    Number(f32),
    JustifyContent(JustifyContent),
    AlignItems(AlignItems),
    AlignSelf(AlignSelf),
    JustifySelf(JustifySelf),
    JustifyItems(JustifyItems),
    AlignContent(AlignContent),
    FlexWrap(FlexWrap),
    FlexDirection(FlexDirection),
    VerticalAlign(VerticalAlign),
    WhiteSpace(WhiteSpace),
    TextAlign(TextAlign),
    CssWide(CssWideKeyword),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Declaration {
    pub property: PropertyId,
    pub value: PropertyValue,
    pub important: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleRule {
    pub selector: Selector,
    pub specificity: Specificity,
    pub declarations: Vec<Declaration>,
    pub source_order: u32,
    pub dependencies: Vec<SelectorDependency>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stylesheet {
    pub source: StyleSource,
    pub rules: Vec<StyleRule>,
}

impl Stylesheet {
    pub fn parse(source: StyleSource, input: &str) -> Self {
        let mut sheet = Self {
            source,
            rules: Vec::new(),
        };
        sheet.append_rules(input, None);
        sheet
    }

    fn append_rules(&mut self, input: &str, subject_namespace: Option<Namespace>) {
        let mut source_order = self
            .rules
            .last()
            .map_or(0, |rule| rule.source_order.saturating_add(1));
        for parsed_rule in syntax::parse_stylesheet(input) {
            let declarations = declarations_from_syntax(&parsed_rule.declarations);
            if declarations.is_empty() {
                continue;
            }
            for selector_text in parsed_rule.selectors {
                if let Some(mut selector) = parse_selector(&selector_text) {
                    if let Some(namespace) = &subject_namespace {
                        selector.restrict_subject_namespace(namespace.clone());
                    }
                    let dependencies = selector.dependencies();
                    self.rules.push(StyleRule {
                        specificity: selector.specificity(),
                        selector,
                        declarations: declarations.clone(),
                        source_order,
                        dependencies,
                    });
                    source_order = source_order.saturating_add(1);
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleSet {
    pub stylesheets: Vec<Stylesheet>,
}

impl StyleSet {
    pub fn for_document(document: &Document) -> Self {
        Self::for_document_with_linked_stylesheets(document, &BTreeMap::new())
    }

    /// Linked sheets are keyed by their owner element to preserve document order.
    pub fn for_document_with_linked_stylesheets(
        document: &Document,
        linked: &BTreeMap<NodeId, String>,
    ) -> Self {
        let mut set = Self::default();
        let mut user_agent = Stylesheet::parse(
            StyleSource::user_agent(),
            "b, strong { font-weight: bolder; }
             h1, h2, h3, h4, h5, h6 { font-weight: bold; }
             body { margin: 8px; background-color: white; }
             area, base, basefont, datalist, head, link, meta, noembed, noframes, param, rp,
             script, style, template, title { display: none; }
             a, abbr, b, cite, code, em, i, kbd, samp, small, span, strong, var { display: inline; }
             pre { white-space: pre; }
             textarea { white-space: pre-wrap; }",
        );
        // Treat until-found as ordinary hidden until reveal and content-visibility are supported.
        user_agent.append_rules(
            "[hidden] { display: none; }
             input[type=hidden i] { display: none !important; }",
            Some(Namespace::Html),
        );
        set.stylesheets.push(user_agent);

        let mut author_sources = Vec::new();
        collect_style_elements(document, linked, &mut author_sources);
        for (index, css) in author_sources.into_iter().enumerate() {
            set.stylesheets.push(Stylesheet::parse(
                StyleSource::author(index as u32 + 1, format!("style-element-{}", index + 1)),
                &css,
            ));
        }
        set
    }

    pub fn rule_count(&self) -> usize {
        self.stylesheets
            .iter()
            .map(|stylesheet| stylesheet.rules.len())
            .fold(0usize, usize::saturating_add)
    }

    pub fn invalidation_dependencies(&self) -> SelectorInvalidationDependencies {
        let mut dependencies = SelectorInvalidationDependencies::new();
        for stylesheet in &self.stylesheets {
            for rule in &stylesheet.rules {
                for dependency in &rule.dependencies {
                    dependencies.register(dependency.clone());
                }
            }
        }
        dependencies
    }

    pub fn local_style_sharing_safe(&self) -> bool {
        self.stylesheets
            .iter()
            .flat_map(|stylesheet| &stylesheet.rules)
            .all(|rule| rule.dependencies.is_empty())
    }

    pub fn snapshot(&self) -> String {
        let mut output = String::new();
        for (sheet_index, sheet) in self.stylesheets.iter().enumerate() {
            output.push_str(&format!(
                "sheet={sheet_index}|origin={:?}|layer={}|label={}\n",
                sheet.source.origin, sheet.source.layer.0, sheet.source.label
            ));
            for rule in &sheet.rules {
                output.push_str(&format!(
                    " rule={}|selector={}|specificity={},{},{}|decls={}\n",
                    rule.source_order,
                    selector_snapshot(&rule.selector),
                    rule.specificity.ids,
                    rule.specificity.classes,
                    rule.specificity.types,
                    rule.declarations.len()
                ));
            }
        }
        output
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CascadePriority {
    important: bool,
    origin: StyleOrigin,
    layer: CascadeLayer,
    specificity: Specificity,
    sheet_order: u32,
    rule_order: u32,
    declaration_order: u32,
}

impl Ord for CascadePriority {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        cascade_origin_rank(self.important, self.origin)
            .cmp(&cascade_origin_rank(other.important, other.origin))
            .then_with(|| {
                cascade_layer_rank(self.important, self.layer)
                    .cmp(&cascade_layer_rank(other.important, other.layer))
            })
            .then_with(|| self.specificity.cmp(&other.specificity))
            .then_with(|| self.sheet_order.cmp(&other.sheet_order))
            .then_with(|| self.rule_order.cmp(&other.rule_order))
            .then_with(|| self.declaration_order.cmp(&other.declaration_order))
    }
}

impl PartialOrd for CascadePriority {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn cascade_origin_rank(important: bool, origin: StyleOrigin) -> u8 {
    match (important, origin) {
        (false, StyleOrigin::UserAgent) => 0,
        (false, StyleOrigin::Author | StyleOrigin::Inline) => 1,
        (true, StyleOrigin::Author | StyleOrigin::Inline) => 2,
        (true, StyleOrigin::UserAgent) => 3,
    }
}

fn cascade_layer_rank(important: bool, layer: CascadeLayer) -> u16 {
    if important {
        u16::MAX - layer.0
    } else {
        layer.0
    }
}

#[derive(Clone, Copy, Debug)]
struct CascadeCandidate {
    priority: CascadePriority,
    value: PropertyValue,
}

pub fn computed_style(document: &Document, node: NodeId, styles: &StyleSet) -> ComputedStyle {
    let mut lineage = Vec::new();
    let mut current = Some(node);
    while let Some(node) = current {
        let Some(dom_node) = document.node(node) else {
            return ComputedStyle::default();
        };
        lineage.push(node);
        current = dom_node.parent;
    }

    let mut parent_style = None;
    let mut style = ComputedStyle::default();
    for node in lineage.into_iter().rev() {
        style = computed_style_with_parent(document, node, styles, parent_style);
        parent_style = Some(style);
    }
    style
}

pub fn computed_style_with_parent(
    document: &Document,
    node: NodeId,
    styles: &StyleSet,
    parent_style: Option<ComputedStyle>,
) -> ComputedStyle {
    let Some(dom_node) = document.node(node) else {
        return ComputedStyle::default();
    };
    let NodeKind::Element(element) = &dom_node.kind else {
        return inherited_style(parent_style);
    };

    let mut candidates = BTreeMap::<PropertyId, Vec<CascadeCandidate>>::new();

    for (sheet_order, stylesheet) in styles.stylesheets.iter().enumerate() {
        for rule in &stylesheet.rules {
            if !rule.selector.matches(document, node) {
                continue;
            }
            apply_declarations(
                &mut candidates,
                &rule.declarations,
                CascadePriority {
                    important: false,
                    origin: stylesheet.source.origin,
                    layer: stylesheet.source.layer,
                    specificity: rule.specificity,
                    sheet_order: sheet_order as u32,
                    rule_order: rule.source_order,
                    declaration_order: 0,
                },
            );
        }
    }

    if let Some(inline) = element.attributes.get("style") {
        let declarations = parse_declarations(inline);
        apply_declarations(
            &mut candidates,
            &declarations,
            CascadePriority {
                important: false,
                origin: StyleOrigin::Inline,
                layer: CascadeLayer(0),
                specificity: Specificity {
                    ids: u16::MAX,
                    classes: u16::MAX,
                    types: u16::MAX,
                },
                sheet_order: u32::MAX,
                rule_order: u32::MAX,
                declaration_order: 0,
            },
        );
    }

    style_from_candidates(candidates, parent_style)
}

fn inherited_style(parent_style: Option<ComputedStyle>) -> ComputedStyle {
    let mut style = ComputedStyle::default();
    if let Some(parent) = parent_style {
        style.color = parent.color;
        style.white_space = parent.white_space;
        style.font_size = parent.font_size;
        style.font_weight = parent.font_weight;
        style.text_align = parent.text_align;
    }
    style
}

fn apply_declarations(
    candidates: &mut BTreeMap<PropertyId, Vec<CascadeCandidate>>,
    declarations: &[Declaration],
    base_priority: CascadePriority,
) {
    for (declaration_order, declaration) in declarations.iter().enumerate() {
        let priority = CascadePriority {
            important: declaration.important,
            declaration_order: declaration_order as u32,
            ..base_priority
        };
        candidates
            .entry(declaration.property)
            .or_default()
            .push(CascadeCandidate {
                priority,
                value: declaration.value,
            });
    }
}

fn style_from_candidates(
    candidates: BTreeMap<PropertyId, Vec<CascadeCandidate>>,
    parent_style: Option<ComputedStyle>,
) -> ComputedStyle {
    let mut style = inherited_style(parent_style);
    for (property, mut property_candidates) in candidates {
        let Some(value) = resolve_cascade_value(&mut property_candidates) else {
            continue;
        };
        match value {
            PropertyValue::CssWide(keyword) => {
                apply_css_wide(&mut style, property, keyword, parent_style);
            }
            value => apply_property_value(&mut style, property, value),
        }
    }
    style
}

fn resolve_cascade_value(candidates: &mut [CascadeCandidate]) -> Option<PropertyValue> {
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.priority));

    let mut reverted_author_origin = false;
    let mut reverted_layers = BTreeSet::new();

    for candidate in candidates.iter().copied() {
        let origin = candidate.priority.origin;
        let author_origin = matches!(origin, StyleOrigin::Author | StyleOrigin::Inline);
        if (author_origin && reverted_author_origin)
            || reverted_layers.contains(&(origin, candidate.priority.layer))
        {
            continue;
        }

        match candidate.value {
            PropertyValue::CssWide(CssWideKeyword::Revert) => {
                if author_origin {
                    reverted_author_origin = true;
                } else {
                    return Some(PropertyValue::CssWide(CssWideKeyword::Unset));
                }
            }
            PropertyValue::CssWide(CssWideKeyword::RevertLayer) => {
                reverted_layers.insert((origin, candidate.priority.layer));
            }
            value => return Some(value),
        }
    }
    None
}

fn apply_css_wide(
    style: &mut ComputedStyle,
    property: PropertyId,
    keyword: CssWideKeyword,
    parent_style: Option<ComputedStyle>,
) {
    match keyword {
        CssWideKeyword::Initial => reset_property_to_initial(style, property),
        CssWideKeyword::Inherit => copy_property_from_parent(style, property, parent_style),
        CssWideKeyword::Unset if is_inherited_property(property) => {
            copy_property_from_parent(style, property, parent_style)
        }
        CssWideKeyword::Unset => reset_property_to_initial(style, property),
        CssWideKeyword::Revert | CssWideKeyword::RevertLayer => {}
    }
}

fn is_inherited_property(property: PropertyId) -> bool {
    matches!(
        property,
        PropertyId::Color
            | PropertyId::FontSize
            | PropertyId::FontWeight
            | PropertyId::WhiteSpace
            | PropertyId::TextAlign
    )
}

fn copy_property_from_parent(
    style: &mut ComputedStyle,
    property: PropertyId,
    parent_style: Option<ComputedStyle>,
) {
    copy_property_from_style(style, property, parent_style.unwrap_or_default());
}

fn reset_property_to_initial(style: &mut ComputedStyle, property: PropertyId) {
    copy_property_from_style(style, property, ComputedStyle::default());
}

fn copy_property_from_style(
    style: &mut ComputedStyle,
    property: PropertyId,
    source: ComputedStyle,
) {
    match property {
        PropertyId::Width => style.width = source.width,
        PropertyId::Height => style.height = source.height,
        PropertyId::MinWidth => style.min_width = source.min_width,
        PropertyId::MaxWidth => style.max_width = source.max_width,
        PropertyId::MinHeight => style.min_height = source.min_height,
        PropertyId::MaxHeight => style.max_height = source.max_height,
        PropertyId::MarginTop => style.margin.top = source.margin.top,
        PropertyId::MarginRight => style.margin.right = source.margin.right,
        PropertyId::MarginBottom => style.margin.bottom = source.margin.bottom,
        PropertyId::MarginLeft => style.margin.left = source.margin.left,
        PropertyId::BorderTopWidth => style.border_width.top = source.border_width.top,
        PropertyId::BorderRightWidth => style.border_width.right = source.border_width.right,
        PropertyId::BorderBottomWidth => style.border_width.bottom = source.border_width.bottom,
        PropertyId::BorderLeftWidth => style.border_width.left = source.border_width.left,
        PropertyId::PaddingTop => style.padding.top = source.padding.top,
        PropertyId::PaddingRight => style.padding.right = source.padding.right,
        PropertyId::PaddingBottom => style.padding.bottom = source.padding.bottom,
        PropertyId::PaddingLeft => style.padding.left = source.padding.left,
        PropertyId::Color => style.color = source.color,
        PropertyId::FontSize => style.font_size = source.font_size,
        PropertyId::FontWeight => style.font_weight = source.font_weight,
        PropertyId::TextAlign => style.text_align = source.text_align,
        PropertyId::BackgroundColor => style.background = source.background,
        PropertyId::BorderColor => style.border_color = source.border_color,
        PropertyId::Display => {
            style.display_none = source.display_none;
            style.display_inline = source.display_inline;
            style.display_flex = source.display_flex;
            style.display_grid = source.display_grid;
            style.establishes_bfc = source.establishes_bfc;
        }
        PropertyId::GridTemplateColumns => {
            style.grid_template_columns = source.grid_template_columns
        }
        PropertyId::GridTemplateRows => style.grid_template_rows = source.grid_template_rows,
        PropertyId::GridColumnStart => style.grid_column_start = source.grid_column_start,
        PropertyId::GridRowStart => style.grid_row_start = source.grid_row_start,
        PropertyId::GridColumnSpan => style.grid_column_span = source.grid_column_span,
        PropertyId::GridRowSpan => style.grid_row_span = source.grid_row_span,
        PropertyId::FlexGrow => style.flex_grow = source.flex_grow,
        PropertyId::FlexShrink => style.flex_shrink = source.flex_shrink,
        PropertyId::JustifyContent => style.justify_content = source.justify_content,
        PropertyId::AlignItems => style.align_items = source.align_items,
        PropertyId::AlignSelf => style.align_self = source.align_self,
        PropertyId::JustifySelf => style.justify_self = source.justify_self,
        PropertyId::JustifyItems => style.justify_items = source.justify_items,
        PropertyId::AlignContent => style.align_content = source.align_content,
        PropertyId::FlexWrap => style.flex_wrap = source.flex_wrap,
        PropertyId::FlexDirection => style.flex_direction = source.flex_direction,
        PropertyId::RowGap => style.row_gap = source.row_gap,
        PropertyId::ColumnGap => style.column_gap = source.column_gap,
        PropertyId::VerticalAlign => style.vertical_align = source.vertical_align,
        PropertyId::WhiteSpace => style.white_space = source.white_space,
    }
}

fn apply_property_value(style: &mut ComputedStyle, property: PropertyId, value: PropertyValue) {
    match (property, value) {
        (PropertyId::Width, PropertyValue::Length(value)) => style.width = Some(value.max(0.0)),
        (PropertyId::Width, PropertyValue::Auto) => style.width = None,
        (PropertyId::Height, PropertyValue::Length(value)) => style.height = Some(value.max(0.0)),
        (PropertyId::Height, PropertyValue::Auto) => style.height = None,
        (PropertyId::MinWidth, PropertyValue::Length(value)) => {
            style.min_width = Some(value.max(0.0))
        }
        (PropertyId::MinWidth, PropertyValue::Auto) => style.min_width = None,
        (PropertyId::MaxWidth, PropertyValue::Length(value)) => {
            style.max_width = Some(value.max(0.0))
        }
        (PropertyId::MaxWidth, PropertyValue::NoneKeyword) => style.max_width = None,
        (PropertyId::MinHeight, PropertyValue::Length(value)) => {
            style.min_height = Some(value.max(0.0))
        }
        (PropertyId::MinHeight, PropertyValue::Auto) => style.min_height = None,
        (PropertyId::MaxHeight, PropertyValue::Length(value)) => {
            style.max_height = Some(value.max(0.0))
        }
        (PropertyId::MaxHeight, PropertyValue::NoneKeyword) => style.max_height = None,
        (PropertyId::MarginTop, PropertyValue::Length(value)) => style.margin.top = value,
        (PropertyId::MarginRight, PropertyValue::Length(value)) => style.margin.right = value,
        (PropertyId::MarginBottom, PropertyValue::Length(value)) => style.margin.bottom = value,
        (PropertyId::MarginLeft, PropertyValue::Length(value)) => style.margin.left = value,
        (PropertyId::BorderTopWidth, PropertyValue::Length(value)) => {
            style.border_width.top = value.max(0.0)
        }
        (PropertyId::BorderRightWidth, PropertyValue::Length(value)) => {
            style.border_width.right = value.max(0.0)
        }
        (PropertyId::BorderBottomWidth, PropertyValue::Length(value)) => {
            style.border_width.bottom = value.max(0.0)
        }
        (PropertyId::BorderLeftWidth, PropertyValue::Length(value)) => {
            style.border_width.left = value.max(0.0)
        }
        (PropertyId::PaddingTop, PropertyValue::Length(value)) => {
            style.padding.top = value.max(0.0)
        }
        (PropertyId::PaddingRight, PropertyValue::Length(value)) => {
            style.padding.right = value.max(0.0)
        }
        (PropertyId::PaddingBottom, PropertyValue::Length(value)) => {
            style.padding.bottom = value.max(0.0)
        }
        (PropertyId::PaddingLeft, PropertyValue::Length(value)) => {
            style.padding.left = value.max(0.0)
        }
        (PropertyId::Color, PropertyValue::Color(color)) => style.color = color,
        (PropertyId::FontSize, PropertyValue::Length(value)) => style.font_size = value,
        (PropertyId::FontSize, PropertyValue::FontSizeScale(scale)) => {
            // Until this declaration is applied, font_size is inherited from the parent.
            style.font_size = (style.font_size * scale).min(MAX_FONT_SIZE_PX);
        }
        (PropertyId::FontWeight, PropertyValue::Number(weight)) => style.font_weight = weight,
        (PropertyId::FontWeight, PropertyValue::Bolder) => {
            style.font_weight = match style.font_weight {
                weight if weight < 350.0 => 400.0,
                weight if weight < 550.0 => 700.0,
                weight => weight.max(900.0),
            }
        }
        (PropertyId::FontWeight, PropertyValue::Lighter) => {
            style.font_weight = match style.font_weight {
                weight if weight < 350.0 => weight.min(100.0),
                weight if weight < 550.0 => 100.0,
                weight if weight < 750.0 => 400.0,
                _ => 700.0,
            }
        }
        (PropertyId::BackgroundColor, PropertyValue::Color(color)) => style.background = color,
        (PropertyId::TextAlign, PropertyValue::TextAlign(value)) => style.text_align = value,
        (PropertyId::BorderColor, PropertyValue::Color(color)) => style.border_color = color,
        (PropertyId::Display, PropertyValue::Display(display)) => {
            style.display_none = display == DisplayValue::None;
            style.display_inline = display == DisplayValue::Inline;
            style.display_flex = display == DisplayValue::Flex;
            style.display_grid = display == DisplayValue::Grid;
            style.establishes_bfc = display == DisplayValue::FlowRoot;
        }
        (PropertyId::GridTemplateColumns, PropertyValue::GridTracks(value)) => {
            style.grid_template_columns = value
        }
        (PropertyId::GridTemplateRows, PropertyValue::GridTracks(value)) => {
            style.grid_template_rows = value
        }
        (PropertyId::GridColumnStart, PropertyValue::GridLineStart(value)) => {
            style.grid_column_start = value
        }
        (PropertyId::GridRowStart, PropertyValue::GridLineStart(value)) => {
            style.grid_row_start = value
        }
        (PropertyId::GridColumnSpan, PropertyValue::GridSpan(value)) => {
            style.grid_column_span = value
        }
        (PropertyId::GridRowSpan, PropertyValue::GridSpan(value)) => style.grid_row_span = value,
        (PropertyId::FlexGrow, PropertyValue::Number(value)) => style.flex_grow = value,
        (PropertyId::FlexShrink, PropertyValue::Number(value)) => style.flex_shrink = value,
        (PropertyId::JustifyContent, PropertyValue::JustifyContent(value)) => {
            style.justify_content = value
        }
        (PropertyId::AlignItems, PropertyValue::AlignItems(value)) => style.align_items = value,
        (PropertyId::AlignSelf, PropertyValue::AlignSelf(value)) => style.align_self = value,
        (PropertyId::JustifySelf, PropertyValue::JustifySelf(value)) => style.justify_self = value,
        (PropertyId::JustifyItems, PropertyValue::JustifyItems(value)) => {
            style.justify_items = value
        }
        (PropertyId::AlignContent, PropertyValue::AlignContent(value)) => {
            style.align_content = value
        }
        (PropertyId::FlexWrap, PropertyValue::FlexWrap(value)) => style.flex_wrap = value,
        (PropertyId::FlexDirection, PropertyValue::FlexDirection(value)) => {
            style.flex_direction = value
        }
        (PropertyId::RowGap, PropertyValue::Length(value)) => style.row_gap = value,
        (PropertyId::ColumnGap, PropertyValue::Length(value)) => style.column_gap = value,
        (PropertyId::VerticalAlign, PropertyValue::VerticalAlign(value)) => {
            style.vertical_align = value
        }
        (PropertyId::WhiteSpace, PropertyValue::WhiteSpace(value)) => style.white_space = value,
        (_, PropertyValue::CssWide(_)) | (_, _) => {}
    }
}

fn collect_style_elements(
    document: &Document,
    linked: &BTreeMap<NodeId, String>,
    output: &mut Vec<String>,
) {
    let mut stack = vec![document.root()];
    while let Some(node) = stack.pop() {
        let Some(current) = document.node(node) else {
            continue;
        };
        if matches!(&current.kind, NodeKind::Element(element) if element.tag_name.as_str() == "style")
        {
            let mut text = String::new();
            collect_text(document, node, &mut text);
            if !text.trim().is_empty() {
                output.push(text);
            }
            continue;
        }
        if let Some(text) = linked.get(&node) {
            output.push(text.clone());
        }
        stack.extend(current.children.iter().rev().copied());
    }
}

fn collect_text(document: &Document, node: NodeId, output: &mut String) {
    let mut stack = document
        .children(node)
        .unwrap_or(&[])
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    while let Some(node) = stack.pop() {
        let Some(current) = document.node(node) else {
            continue;
        };
        match &current.kind {
            NodeKind::Text(text) => {
                if !output.is_empty() {
                    output.push(' ');
                }
                output.push_str(text);
            }
            NodeKind::Document | NodeKind::Element(_) => {
                stack.extend(current.children.iter().rev().copied());
            }
        }
    }
}

fn parse_declarations(input: &str) -> Vec<Declaration> {
    let declarations = syntax::parse_declarations(input);
    declarations_from_syntax(&declarations)
}

fn declarations_from_syntax(input: &[syntax::ParsedDeclaration]) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    for declaration in input {
        append_property(
            &mut declarations,
            declaration.name.as_str(),
            declaration.value.as_str(),
            declaration.important,
        );
    }
    declarations
}

fn append_property(output: &mut Vec<Declaration>, name: &str, value: &str, important: bool) {
    if let Some(keyword) = parse_css_wide(value) {
        push_css_wide(output, name, keyword, important);
        return;
    }

    match name {
        "width" => push_sizing_value(output, PropertyId::Width, value, true, false, important),
        "height" => push_sizing_value(output, PropertyId::Height, value, true, false, important),
        "min-width" => {
            push_sizing_value(output, PropertyId::MinWidth, value, true, false, important)
        }
        "max-width" => {
            push_sizing_value(output, PropertyId::MaxWidth, value, false, true, important)
        }
        "min-height" => {
            push_sizing_value(output, PropertyId::MinHeight, value, true, false, important)
        }
        "max-height" => {
            push_sizing_value(output, PropertyId::MaxHeight, value, false, true, important)
        }
        "margin" => push_edges(
            output,
            value,
            [
                PropertyId::MarginTop,
                PropertyId::MarginRight,
                PropertyId::MarginBottom,
                PropertyId::MarginLeft,
            ],
            true,
            important,
        ),
        "padding" => push_edges(
            output,
            value,
            [
                PropertyId::PaddingTop,
                PropertyId::PaddingRight,
                PropertyId::PaddingBottom,
                PropertyId::PaddingLeft,
            ],
            false,
            important,
        ),
        "border-width" => push_edges(
            output,
            value,
            [
                PropertyId::BorderTopWidth,
                PropertyId::BorderRightWidth,
                PropertyId::BorderBottomWidth,
                PropertyId::BorderLeftWidth,
            ],
            false,
            important,
        ),
        "margin-top" => push_length(output, PropertyId::MarginTop, value, true, important),
        "margin-right" => push_length(output, PropertyId::MarginRight, value, true, important),
        "margin-bottom" => push_length(output, PropertyId::MarginBottom, value, true, important),
        "margin-left" => push_length(output, PropertyId::MarginLeft, value, true, important),
        "padding-top" => push_length(output, PropertyId::PaddingTop, value, false, important),
        "padding-right" => push_length(output, PropertyId::PaddingRight, value, false, important),
        "padding-bottom" => push_length(output, PropertyId::PaddingBottom, value, false, important),
        "padding-left" => push_length(output, PropertyId::PaddingLeft, value, false, important),
        "border-top-width" => {
            push_length(output, PropertyId::BorderTopWidth, value, false, important)
        }
        "border-right-width" => push_length(
            output,
            PropertyId::BorderRightWidth,
            value,
            false,
            important,
        ),
        "border-bottom-width" => push_length(
            output,
            PropertyId::BorderBottomWidth,
            value,
            false,
            important,
        ),
        "border-left-width" => {
            push_length(output, PropertyId::BorderLeftWidth, value, false, important)
        }
        "font-size" => {
            if let Some(value) = syntax::parse_font_size(value) {
                output.push(Declaration {
                    property: PropertyId::FontSize,
                    value,
                    important,
                });
            }
        }
        "font-weight" => {
            if let Some(value) = syntax::parse_font_weight(value) {
                output.push(Declaration {
                    property: PropertyId::FontWeight,
                    value,
                    important,
                });
            }
        }
        "color" => {
            if let Some(color) = parse_color(value) {
                output.push(Declaration {
                    property: PropertyId::Color,
                    value: PropertyValue::Color(color),
                    important,
                });
            }
        }
        "background" | "background-color" => {
            if let Some(color) = parse_color(value) {
                output.push(Declaration {
                    property: PropertyId::BackgroundColor,
                    value: PropertyValue::Color(color),
                    important,
                });
            }
        }
        "border-color" => {
            if let Some(color) = parse_color(value) {
                output.push(Declaration {
                    property: PropertyId::BorderColor,
                    value: PropertyValue::Color(color),
                    important,
                });
            }
        }
        "grid-template-columns" => {
            if let Some(value) = parse_grid_track_list(value) {
                output.push(Declaration {
                    property: PropertyId::GridTemplateColumns,
                    value: PropertyValue::GridTracks(value),
                    important,
                });
            }
        }
        "grid-template-rows" => {
            if let Some(value) = parse_grid_track_list(value) {
                output.push(Declaration {
                    property: PropertyId::GridTemplateRows,
                    value: PropertyValue::GridTracks(value),
                    important,
                });
            }
        }
        "grid-column-start" => {
            push_grid_line_start(output, PropertyId::GridColumnStart, value, important)
        }
        "grid-row-start" => {
            push_grid_line_start(output, PropertyId::GridRowStart, value, important)
        }
        "grid-column-end" => push_grid_span(output, PropertyId::GridColumnSpan, value, important),
        "grid-row-end" => push_grid_span(output, PropertyId::GridRowSpan, value, important),
        "flex-grow" => push_non_negative_number(output, PropertyId::FlexGrow, value, important),
        "flex-shrink" => push_non_negative_number(output, PropertyId::FlexShrink, value, important),
        "row-gap" => push_gap_value(output, PropertyId::RowGap, value, important),
        "column-gap" => push_gap_value(output, PropertyId::ColumnGap, value, important),
        "gap" => push_gap_shorthand(output, value, important),
        "align-content" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("normal") {
                Some(AlignContent::Normal)
            } else if value.eq_ignore_ascii_case("stretch") {
                Some(AlignContent::Stretch)
            } else if value.eq_ignore_ascii_case("flex-start") {
                Some(AlignContent::FlexStart)
            } else if value.eq_ignore_ascii_case("flex-end") {
                Some(AlignContent::FlexEnd)
            } else if value.eq_ignore_ascii_case("center") {
                Some(AlignContent::Center)
            } else if value.eq_ignore_ascii_case("space-between") {
                Some(AlignContent::SpaceBetween)
            } else if value.eq_ignore_ascii_case("space-around") {
                Some(AlignContent::SpaceAround)
            } else if value.eq_ignore_ascii_case("space-evenly") {
                Some(AlignContent::SpaceEvenly)
            } else {
                None
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::AlignContent,
                    value: PropertyValue::AlignContent(value),
                    important,
                });
            }
        }
        "flex-direction" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("row") {
                Some(FlexDirection::Row)
            } else if value.eq_ignore_ascii_case("row-reverse") {
                Some(FlexDirection::RowReverse)
            } else {
                None
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::FlexDirection,
                    value: PropertyValue::FlexDirection(value),
                    important,
                });
            }
        }
        "flex-wrap" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("nowrap") {
                Some(FlexWrap::NoWrap)
            } else if value.eq_ignore_ascii_case("wrap") {
                Some(FlexWrap::Wrap)
            } else if value.eq_ignore_ascii_case("wrap-reverse") {
                Some(FlexWrap::WrapReverse)
            } else {
                None
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::FlexWrap,
                    value: PropertyValue::FlexWrap(value),
                    important,
                });
            }
        }
        "align-items" => {
            if let Some(value) = parse_bounded_cross_alignment(value) {
                output.push(Declaration {
                    property: PropertyId::AlignItems,
                    value: PropertyValue::AlignItems(value),
                    important,
                });
            }
        }
        "align-self" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("auto") {
                Some(AlignSelf::Auto)
            } else {
                parse_bounded_cross_alignment(value).map(|value| match value {
                    AlignItems::Stretch => AlignSelf::Stretch,
                    AlignItems::FlexStart => AlignSelf::FlexStart,
                    AlignItems::FlexEnd => AlignSelf::FlexEnd,
                    AlignItems::Center => AlignSelf::Center,
                })
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::AlignSelf,
                    value: PropertyValue::AlignSelf(value),
                    important,
                });
            }
        }
        "justify-self" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("auto") {
                Some(JustifySelf::Auto)
            } else if value.eq_ignore_ascii_case("stretch") || value.eq_ignore_ascii_case("normal")
            {
                Some(JustifySelf::Stretch)
            } else if value.eq_ignore_ascii_case("start")
                || value.eq_ignore_ascii_case("flex-start")
            {
                Some(JustifySelf::Start)
            } else if value.eq_ignore_ascii_case("end") || value.eq_ignore_ascii_case("flex-end") {
                Some(JustifySelf::End)
            } else if value.eq_ignore_ascii_case("center") {
                Some(JustifySelf::Center)
            } else {
                None
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::JustifySelf,
                    value: PropertyValue::JustifySelf(value),
                    important,
                });
            }
        }
        "justify-items" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("normal") {
                Some(JustifyItems::Normal)
            } else if value.eq_ignore_ascii_case("stretch") {
                Some(JustifyItems::Stretch)
            } else if value.eq_ignore_ascii_case("start")
                || value.eq_ignore_ascii_case("flex-start")
            {
                Some(JustifyItems::Start)
            } else if value.eq_ignore_ascii_case("end") || value.eq_ignore_ascii_case("flex-end") {
                Some(JustifyItems::End)
            } else if value.eq_ignore_ascii_case("center") {
                Some(JustifyItems::Center)
            } else {
                None
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::JustifyItems,
                    value: PropertyValue::JustifyItems(value),
                    important,
                });
            }
        }
        "justify-content" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("normal") {
                Some(JustifyContent::Normal)
            } else if value.eq_ignore_ascii_case("stretch") {
                Some(JustifyContent::Stretch)
            } else if value.eq_ignore_ascii_case("flex-start") {
                Some(JustifyContent::FlexStart)
            } else if value.eq_ignore_ascii_case("flex-end") {
                Some(JustifyContent::FlexEnd)
            } else if value.eq_ignore_ascii_case("center") {
                Some(JustifyContent::Center)
            } else if value.eq_ignore_ascii_case("space-between") {
                Some(JustifyContent::SpaceBetween)
            } else if value.eq_ignore_ascii_case("space-around") {
                Some(JustifyContent::SpaceAround)
            } else if value.eq_ignore_ascii_case("space-evenly") {
                Some(JustifyContent::SpaceEvenly)
            } else {
                None
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::JustifyContent,
                    value: PropertyValue::JustifyContent(value),
                    important,
                });
            }
        }
        "display" => {
            let display = if value.eq_ignore_ascii_case("none") {
                Some(DisplayValue::None)
            } else if value.eq_ignore_ascii_case("block") {
                Some(DisplayValue::Block)
            } else if value.eq_ignore_ascii_case("inline") {
                Some(DisplayValue::Inline)
            } else if value.eq_ignore_ascii_case("flex") {
                Some(DisplayValue::Flex)
            } else if value.eq_ignore_ascii_case("grid") {
                Some(DisplayValue::Grid)
            } else if value.eq_ignore_ascii_case("flow-root") {
                Some(DisplayValue::FlowRoot)
            } else {
                None
            };
            if let Some(display) = display {
                output.push(Declaration {
                    property: PropertyId::Display,
                    value: PropertyValue::Display(display),
                    important,
                });
            }
        }
        "white-space" => {
            let value = match value.trim().to_ascii_lowercase().as_str() {
                "normal" => WhiteSpace::Normal,
                "pre" => WhiteSpace::Pre,
                "pre-wrap" => WhiteSpace::PreWrap,
                _ => return,
            };
            output.push(Declaration {
                property: PropertyId::WhiteSpace,
                value: PropertyValue::WhiteSpace(value),
                important,
            });
        }
        "text-align" => {
            if let Some(alignment) = syntax::parse_text_align(value) {
                output.push(Declaration {
                    property: PropertyId::TextAlign,
                    value: PropertyValue::TextAlign(alignment),
                    important,
                });
            }
        }
        "vertical-align" => {
            let value = value.trim();
            let value = if value.eq_ignore_ascii_case("baseline") {
                Some(VerticalAlign::Baseline)
            } else if value.eq_ignore_ascii_case("top") {
                Some(VerticalAlign::Top)
            } else if value.eq_ignore_ascii_case("bottom") {
                Some(VerticalAlign::Bottom)
            } else {
                None
            };
            if let Some(value) = value {
                output.push(Declaration {
                    property: PropertyId::VerticalAlign,
                    value: PropertyValue::VerticalAlign(value),
                    important,
                });
            }
        }
        _ => {}
    }
}

fn parse_css_wide(value: &str) -> Option<CssWideKeyword> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("initial") {
        Some(CssWideKeyword::Initial)
    } else if value.eq_ignore_ascii_case("inherit") {
        Some(CssWideKeyword::Inherit)
    } else if value.eq_ignore_ascii_case("unset") {
        Some(CssWideKeyword::Unset)
    } else if value.eq_ignore_ascii_case("revert") {
        Some(CssWideKeyword::Revert)
    } else if value.eq_ignore_ascii_case("revert-layer") {
        Some(CssWideKeyword::RevertLayer)
    } else {
        None
    }
}

fn push_css_wide(
    output: &mut Vec<Declaration>,
    name: &str,
    keyword: CssWideKeyword,
    important: bool,
) {
    let properties: &[PropertyId] = match name {
        "width" => &[PropertyId::Width],
        "height" => &[PropertyId::Height],
        "min-width" => &[PropertyId::MinWidth],
        "max-width" => &[PropertyId::MaxWidth],
        "min-height" => &[PropertyId::MinHeight],
        "max-height" => &[PropertyId::MaxHeight],
        "margin" => &[
            PropertyId::MarginTop,
            PropertyId::MarginRight,
            PropertyId::MarginBottom,
            PropertyId::MarginLeft,
        ],
        "padding" => &[
            PropertyId::PaddingTop,
            PropertyId::PaddingRight,
            PropertyId::PaddingBottom,
            PropertyId::PaddingLeft,
        ],
        "border-width" => &[
            PropertyId::BorderTopWidth,
            PropertyId::BorderRightWidth,
            PropertyId::BorderBottomWidth,
            PropertyId::BorderLeftWidth,
        ],
        "margin-top" => &[PropertyId::MarginTop],
        "margin-right" => &[PropertyId::MarginRight],
        "margin-bottom" => &[PropertyId::MarginBottom],
        "margin-left" => &[PropertyId::MarginLeft],
        "padding-top" => &[PropertyId::PaddingTop],
        "padding-right" => &[PropertyId::PaddingRight],
        "padding-bottom" => &[PropertyId::PaddingBottom],
        "padding-left" => &[PropertyId::PaddingLeft],
        "border-top-width" => &[PropertyId::BorderTopWidth],
        "border-right-width" => &[PropertyId::BorderRightWidth],
        "border-bottom-width" => &[PropertyId::BorderBottomWidth],
        "border-left-width" => &[PropertyId::BorderLeftWidth],
        "color" => &[PropertyId::Color],
        "font-size" => &[PropertyId::FontSize],
        "font-weight" => &[PropertyId::FontWeight],
        "text-align" => &[PropertyId::TextAlign],
        "background" | "background-color" => &[PropertyId::BackgroundColor],
        "border-color" => &[PropertyId::BorderColor],
        "display" => &[PropertyId::Display],
        "grid-template-columns" => &[PropertyId::GridTemplateColumns],
        "grid-template-rows" => &[PropertyId::GridTemplateRows],
        "grid-column-start" => &[PropertyId::GridColumnStart],
        "grid-row-start" => &[PropertyId::GridRowStart],
        "grid-column-end" => &[PropertyId::GridColumnSpan],
        "grid-row-end" => &[PropertyId::GridRowSpan],
        "flex-grow" => &[PropertyId::FlexGrow],
        "flex-shrink" => &[PropertyId::FlexShrink],
        "justify-content" => &[PropertyId::JustifyContent],
        "align-items" => &[PropertyId::AlignItems],
        "align-self" => &[PropertyId::AlignSelf],
        "justify-self" => &[PropertyId::JustifySelf],
        "justify-items" => &[PropertyId::JustifyItems],
        "align-content" => &[PropertyId::AlignContent],
        "flex-wrap" => &[PropertyId::FlexWrap],
        "flex-direction" => &[PropertyId::FlexDirection],
        "row-gap" => &[PropertyId::RowGap],
        "column-gap" => &[PropertyId::ColumnGap],
        "gap" => &[PropertyId::RowGap, PropertyId::ColumnGap],
        "vertical-align" => &[PropertyId::VerticalAlign],
        "white-space" => &[PropertyId::WhiteSpace],
        _ => return,
    };
    for property in properties {
        output.push(Declaration {
            property: *property,
            value: PropertyValue::CssWide(keyword),
            important,
        });
    }
}

fn push_sizing_value(
    output: &mut Vec<Declaration>,
    property: PropertyId,
    value: &str,
    allow_auto: bool,
    allow_none: bool,
    important: bool,
) {
    let value = value.trim();
    if allow_auto && value.eq_ignore_ascii_case("auto") {
        output.push(Declaration {
            property,
            value: PropertyValue::Auto,
            important,
        });
        return;
    }
    if allow_none && value.eq_ignore_ascii_case("none") {
        output.push(Declaration {
            property,
            value: PropertyValue::NoneKeyword,
            important,
        });
        return;
    }
    push_length(output, property, value, false, important);
}

fn parse_grid_track_list(value: &str) -> Option<GridTrackList> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(GridTrackList::default());
    }

    let mut tracks = [GridTrackSize::Fixed(0.0); MAX_EXPLICIT_GRID_TRACKS];
    let mut len = 0usize;
    for part in value.split_whitespace() {
        if len == MAX_EXPLICIT_GRID_TRACKS {
            return None;
        }
        let track = if part.eq_ignore_ascii_case("auto") {
            GridTrackSize::Auto
        } else if part.eq_ignore_ascii_case("min-content") {
            GridTrackSize::MinContent
        } else if part.eq_ignore_ascii_case("max-content") {
            GridTrackSize::MaxContent
        } else if let Some(factor) = parse_fr(part) {
            GridTrackSize::Fraction(factor)
        } else {
            GridTrackSize::Fixed(parse_px(part).filter(|size| *size >= 0.0)?)
        };
        tracks[len] = track;
        len += 1;
    }
    if len == 0 {
        return None;
    }
    GridTrackList::from_tracks(&tracks[..len])
}

fn parse_fr(value: &str) -> Option<f32> {
    let value = value.trim();
    let split = value.len().checked_sub(2)?;
    let suffix = value.get(split..)?;
    if !suffix.eq_ignore_ascii_case("fr") {
        return None;
    }
    let factor = value.get(..split)?.parse::<f32>().ok()?;
    (factor.is_finite() && factor >= 0.0).then_some(factor)
}

fn push_grid_line_start(
    output: &mut Vec<Declaration>,
    property: PropertyId,
    value: &str,
    important: bool,
) {
    let value = value.trim();
    let start = if value.eq_ignore_ascii_case("auto") {
        Some(None)
    } else {
        value.parse::<u8>().ok().filter(|line| *line > 0).map(Some)
    };
    if let Some(start) = start {
        output.push(Declaration {
            property,
            value: PropertyValue::GridLineStart(start),
            important,
        });
    }
}

fn push_grid_span(
    output: &mut Vec<Declaration>,
    property: PropertyId,
    value: &str,
    important: bool,
) {
    let value = value.trim();
    let span = if value.eq_ignore_ascii_case("auto") {
        Some(1)
    } else {
        let mut parts = value.split_whitespace();
        match (parts.next(), parts.next(), parts.next()) {
            (Some(keyword), Some(span), None) if keyword.eq_ignore_ascii_case("span") => {
                span.parse::<u8>().ok().filter(|span| *span > 0)
            }
            _ => None,
        }
    };
    if let Some(span) = span {
        output.push(Declaration {
            property,
            value: PropertyValue::GridSpan(span),
            important,
        });
    }
}

fn push_length(
    output: &mut Vec<Declaration>,
    property: PropertyId,
    value: &str,
    negative: bool,
    important: bool,
) {
    if let Some(mut value) = parse_px(value) {
        if !negative {
            value = value.max(0.0);
        }
        output.push(Declaration {
            property,
            value: PropertyValue::Length(value),
            important,
        });
    }
}

fn parse_bounded_cross_alignment(value: &str) -> Option<AlignItems> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("stretch") || value.eq_ignore_ascii_case("normal") {
        Some(AlignItems::Stretch)
    } else if value.eq_ignore_ascii_case("flex-start") || value.eq_ignore_ascii_case("start") {
        Some(AlignItems::FlexStart)
    } else if value.eq_ignore_ascii_case("flex-end") || value.eq_ignore_ascii_case("end") {
        Some(AlignItems::FlexEnd)
    } else if value.eq_ignore_ascii_case("center") {
        Some(AlignItems::Center)
    } else {
        None
    }
}

fn push_gap_shorthand(output: &mut Vec<Declaration>, value: &str, important: bool) {
    let mut parts = value.split_whitespace();
    let Some(row) = parts.next() else {
        return;
    };
    let column = parts.next();
    if parts.next().is_some() {
        return;
    }

    let Some(row) = parse_gap_component(row) else {
        return;
    };
    let column = match column {
        Some(column) => {
            let Some(column) = parse_gap_component(column) else {
                return;
            };
            column
        }
        None => row,
    };

    output.push(Declaration {
        property: PropertyId::RowGap,
        value: PropertyValue::Length(row),
        important,
    });
    output.push(Declaration {
        property: PropertyId::ColumnGap,
        value: PropertyValue::Length(column),
        important,
    });
}

fn push_gap_value(
    output: &mut Vec<Declaration>,
    property: PropertyId,
    value: &str,
    important: bool,
) {
    let Some(value) = parse_gap_component(value) else {
        return;
    };
    output.push(Declaration {
        property,
        value: PropertyValue::Length(value),
        important,
    });
}

fn parse_gap_component(value: &str) -> Option<f32> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") {
        return Some(0.0);
    }
    let value = parse_px(value)?;
    (value >= 0.0).then_some(value)
}

fn push_non_negative_number(
    output: &mut Vec<Declaration>,
    property: PropertyId,
    value: &str,
    important: bool,
) {
    let Ok(value) = value.trim().parse::<f32>() else {
        return;
    };
    if !value.is_finite() || value < 0.0 {
        return;
    }
    output.push(Declaration {
        property,
        value: PropertyValue::Number(value),
        important,
    });
}

fn push_edges(
    output: &mut Vec<Declaration>,
    value: &str,
    properties: [PropertyId; 4],
    negative: bool,
    important: bool,
) {
    let Some(edges) = parse_edge_sizes(value) else {
        return;
    };
    let values = [edges.top, edges.right, edges.bottom, edges.left];
    for (property, mut value) in properties.into_iter().zip(values) {
        if !negative {
            value = value.max(0.0);
        }
        output.push(Declaration {
            property,
            value: PropertyValue::Length(value),
            important,
        });
    }
}

fn parse_px(value: &str) -> Option<f32> {
    let parsed = value
        .trim()
        .strip_suffix("px")
        .unwrap_or(value.trim())
        .parse::<f32>()
        .ok()?;
    parsed.is_finite().then_some(parsed)
}

fn parse_edge_sizes(value: &str) -> Option<EdgeSizes> {
    let mut values = [0.0; 4];
    let mut len = 0usize;
    for part in value.split_whitespace() {
        if len == values.len() {
            return None;
        }
        values[len] = parse_px(part)?;
        len += 1;
    }

    match len {
        1 => Some(EdgeSizes::all(values[0])),
        2 => Some(EdgeSizes::new(values[0], values[1], values[0], values[1])),
        3 => Some(EdgeSizes::new(values[0], values[1], values[2], values[1])),
        4 => Some(EdgeSizes::new(values[0], values[1], values[2], values[3])),
        _ => None,
    }
}

fn parse_color(value: &str) -> Option<Color> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("transparent") {
        return Some(Color::TRANSPARENT);
    }
    if let Ok((red, green, blue)) = cssparser::color::parse_named_color(value) {
        return Some(Color::rgb(red, green, blue));
    }

    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    Some(Color::rgb(
        u8::from_str_radix(hex.get(0..2)?, 16).ok()?,
        u8::from_str_radix(hex.get(2..4)?, 16).ok()?,
        u8::from_str_radix(hex.get(4..6)?, 16).ok()?,
    ))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirtyFlags {
    pub style: bool,
    pub layout: bool,
    pub paint: bool,
}

impl DirtyFlags {
    pub const STYLE_LAYOUT_PAINT: Self = Self {
        style: true,
        layout: true,
        paint: true,
    };

    pub const LAYOUT_PAINT: Self = Self {
        style: false,
        layout: true,
        paint: true,
    };

    fn merge(&mut self, other: Self) {
        self.style |= other.style;
        self.layout |= other.layout;
        self.paint |= other.paint;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InvalidationSet {
    pub entries: BTreeMap<NodeId, DirtyFlags>,
    pub through_generation: u64,
}

impl InvalidationSet {
    pub fn from_document_since(document: &Document, generation: u64) -> Self {
        let dependencies = SelectorInvalidationDependencies::default();
        Self::from_document_since_with_dependencies(document, generation, &dependencies)
    }

    pub fn from_document_since_with_styles(
        document: &Document,
        generation: u64,
        styles: &StyleSet,
    ) -> Self {
        let dependencies = styles.invalidation_dependencies();
        Self::from_document_since_with_dependencies(document, generation, &dependencies)
    }

    pub fn from_document_since_with_dependencies(
        document: &Document,
        generation: u64,
        dependencies: &SelectorInvalidationDependencies,
    ) -> Self {
        let mut set = Self {
            entries: BTreeMap::new(),
            through_generation: document.generation(),
        };

        let records = match document.mutation_records_since(generation) {
            Ok(records) => records,
            Err(_) => return Self::for_stylesheet_change(document),
        };

        let has_document_dependencies = dependencies.has_scope(SelectorDependencyScope::Document);
        for record in records {
            // Text can change an ancestor's directionality, which can in turn affect
            // descendants and sibling selectors outside the mutated subtree.
            if has_document_dependencies
                && match &record.kind {
                    MutationKind::NodeCreated { .. } => false,
                    MutationKind::ChildAdded { parent, .. } => document.is_connected(*parent),
                    MutationKind::Reparented {
                        old_parent,
                        new_parent,
                        ..
                    } => old_parent
                        .iter()
                        .chain(new_parent)
                        .any(|parent| document.is_connected(*parent)),
                    MutationKind::Attribute { node, name } => {
                        dependencies.entries().iter().any(|dependency| {
                            dependency.scope == SelectorDependencyScope::Document
                                && (dependency.trigger.attributes.is_empty()
                                    || dependency.trigger.depends_on_attribute(name))
                        }) && document.is_connected(*node)
                    }
                    MutationKind::CharacterData { node } => document.is_connected(*node),
                }
            {
                return Self::for_stylesheet_change(document);
            }
            match &record.kind {
                MutationKind::NodeCreated { node } => {
                    if document.is_connected(*node) {
                        set.mark(*node, DirtyFlags::STYLE_LAYOUT_PAINT);
                    }
                }
                MutationKind::ChildAdded { parent, child } => {
                    if document.is_connected(*parent) {
                        set.mark(*child, DirtyFlags::STYLE_LAYOUT_PAINT);
                        set.mark_ancestors(document, Some(*parent), DirtyFlags::LAYOUT_PAINT);
                        set.mark_structural_dependents(document, *parent, *child, dependencies);
                    }
                }
                MutationKind::Reparented {
                    child,
                    old_parent,
                    new_parent,
                } => {
                    let child_connected = document.is_connected(*child);
                    let old_connected = old_parent.is_some_and(|node| document.is_connected(node));
                    let new_connected = new_parent.is_some_and(|node| document.is_connected(node));
                    if child_connected {
                        set.mark(*child, DirtyFlags::STYLE_LAYOUT_PAINT);
                    }
                    if old_connected {
                        set.mark_ancestors(document, *old_parent, DirtyFlags::LAYOUT_PAINT);
                    }
                    if new_connected {
                        set.mark_ancestors(document, *new_parent, DirtyFlags::LAYOUT_PAINT);
                    }
                    if child_connected
                        && dependencies.has_scope(SelectorDependencyScope::Descendants)
                    {
                        mark_subtree(document, *child, &mut set, DirtyFlags::STYLE_LAYOUT_PAINT);
                    }
                    if (old_connected || new_connected)
                        && dependencies.has_scope(SelectorDependencyScope::FollowingSiblings)
                    {
                        if let Some(old_parent) = old_parent {
                            set.mark_child_subtrees(
                                document,
                                *old_parent,
                                DirtyFlags::STYLE_LAYOUT_PAINT,
                            );
                        }
                        if let Some(new_parent) = new_parent {
                            set.mark_following_sibling_subtrees(
                                document,
                                *new_parent,
                                *child,
                                DirtyFlags::STYLE_LAYOUT_PAINT,
                            );
                        }
                    }
                    if (old_connected || new_connected)
                        && dependencies.has_scope(SelectorDependencyScope::SiblingSet)
                    {
                        if let Some(old_parent) = old_parent {
                            set.mark_child_subtrees(
                                document,
                                *old_parent,
                                DirtyFlags::STYLE_LAYOUT_PAINT,
                            );
                        }
                        if let Some(new_parent) = new_parent {
                            set.mark_child_subtrees(
                                document,
                                *new_parent,
                                DirtyFlags::STYLE_LAYOUT_PAINT,
                            );
                        }
                    }
                }
                MutationKind::Attribute { node, name } => {
                    if !document.is_connected(*node) {
                        continue;
                    }
                    let mut affects_layout = false;
                    if matches!(name.as_str(), "id" | "class" | "style") {
                        set.mark(*node, DirtyFlags::STYLE_LAYOUT_PAINT);
                        affects_layout = true;
                    }
                    affects_layout |=
                        set.mark_selector_dependents(document, *node, name, dependencies);
                    if affects_layout {
                        let parent = document.node(*node).and_then(|node| node.parent);
                        set.mark_ancestors(document, parent, DirtyFlags::LAYOUT_PAINT);
                    }
                }
                MutationKind::CharacterData { node } => {
                    if !document.is_connected(*node) {
                        continue;
                    }
                    set.mark(*node, DirtyFlags::LAYOUT_PAINT);
                    let parent = document.node(*node).and_then(|node| node.parent);
                    set.mark_ancestors(document, parent, DirtyFlags::LAYOUT_PAINT);
                }
            }
        }

        set
    }

    pub fn for_stylesheet_change(document: &Document) -> Self {
        let mut set = Self {
            entries: BTreeMap::new(),
            through_generation: document.generation(),
        };
        mark_subtree(
            document,
            document.root(),
            &mut set,
            DirtyFlags::STYLE_LAYOUT_PAINT,
        );
        set
    }

    fn mark(&mut self, node: NodeId, flags: DirtyFlags) {
        self.entries.entry(node).or_default().merge(flags);
    }

    fn mark_ancestors(&mut self, document: &Document, mut node: Option<NodeId>, flags: DirtyFlags) {
        while let Some(current) = node {
            self.mark(current, flags);
            node = document.node(current).and_then(|node| node.parent);
        }
    }

    fn mark_selector_dependents(
        &mut self,
        document: &Document,
        node: NodeId,
        attribute: &str,
        dependencies: &SelectorInvalidationDependencies,
    ) -> bool {
        let mut affected = false;
        for dependency in dependencies.for_attribute(attribute) {
            affected = true;
            match dependency.scope {
                SelectorDependencyScope::SelfNode => {
                    self.mark(node, DirtyFlags::STYLE_LAYOUT_PAINT);
                }
                SelectorDependencyScope::Descendants => {
                    for child in document.children(node).unwrap_or(&[]) {
                        mark_subtree(document, *child, self, DirtyFlags::STYLE_LAYOUT_PAINT);
                    }
                }
                SelectorDependencyScope::FollowingSiblings => {
                    if let Some(parent) = document.node(node).and_then(|node| node.parent) {
                        self.mark_following_sibling_subtrees(
                            document,
                            parent,
                            node,
                            DirtyFlags::STYLE_LAYOUT_PAINT,
                        );
                    }
                }
                SelectorDependencyScope::SiblingSet => {
                    if let Some(parent) = document.node(node).and_then(|node| node.parent) {
                        self.mark_child_subtrees(document, parent, DirtyFlags::STYLE_LAYOUT_PAINT);
                    }
                }
                SelectorDependencyScope::Document => {}
            }
        }
        affected
    }

    fn mark_structural_dependents(
        &mut self,
        document: &Document,
        parent: NodeId,
        child: NodeId,
        dependencies: &SelectorInvalidationDependencies,
    ) {
        if dependencies.has_scope(SelectorDependencyScope::Descendants) {
            mark_subtree(document, child, self, DirtyFlags::STYLE_LAYOUT_PAINT);
        }
        if dependencies.has_scope(SelectorDependencyScope::FollowingSiblings) {
            self.mark_following_sibling_subtrees(
                document,
                parent,
                child,
                DirtyFlags::STYLE_LAYOUT_PAINT,
            );
        }
        if dependencies.has_scope(SelectorDependencyScope::SiblingSet) {
            self.mark_child_subtrees(document, parent, DirtyFlags::STYLE_LAYOUT_PAINT);
        }
    }

    fn mark_following_sibling_subtrees(
        &mut self,
        document: &Document,
        parent: NodeId,
        node: NodeId,
        flags: DirtyFlags,
    ) {
        let Some(children) = document.children(parent) else {
            return;
        };
        let Some(position) = children.iter().position(|child| *child == node) else {
            self.mark_child_subtrees(document, parent, flags);
            return;
        };
        for sibling in children.iter().skip(position + 1) {
            mark_subtree(document, *sibling, self, flags);
        }
    }

    fn mark_child_subtrees(&mut self, document: &Document, parent: NodeId, flags: DirtyFlags) {
        for child in document.children(parent).unwrap_or(&[]) {
            mark_subtree(document, *child, self, flags);
        }
    }
}

fn mark_subtree(document: &Document, node: NodeId, set: &mut InvalidationSet, flags: DirtyFlags) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        set.mark(node, flags);
        if let Some(children) = document.children(node) {
            stack.extend(children.iter().rev().copied());
        }
    }
}

fn selector_snapshot(selector: &Selector) -> String {
    selector.snapshot()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rarog_dom::{ElementData, NodeKind};

    fn document_with_element(tag: &str, attributes: &[(&str, &str)]) -> (Document, NodeId) {
        let mut document = Document::new();
        let mut attrs = BTreeMap::new();
        for (name, value) in attributes {
            attrs.insert((*name).into(), (*value).into());
        }
        let node = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::html(tag).with_attributes(attrs)),
            )
            .unwrap();
        (document, node)
    }

    #[test]
    fn hidden_user_agent_rules_only_apply_to_html_elements() {
        let (mut document, html) = document_with_element("div", &[("hidden", "until-found")]);
        let svg = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::new(Namespace::Svg, "svg")),
            )
            .unwrap();
        document.set_attribute(svg, "hidden", "").unwrap();
        let style = StyleSet::for_document(&document);
        assert!(computed_style(&document, html, &style).display_none);
        assert!(!computed_style(&document, svg, &style).display_none);
    }

    #[test]
    fn attribute_selectors_match_values_and_case_without_changing_dom_values() {
        let (mut document, node) = document_with_element(
            "a",
            &[
                ("lang", "RU-ru"),
                ("href", "/Docs/Гид.html"),
                ("rel", "TAG\talternate\u{c}next"),
                ("data-name", "TAG Я"),
                ("data-empty", ""),
            ],
        );
        let svg = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::new(Namespace::Svg, "svg")),
            )
            .unwrap();
        document.set_attribute(svg, "viewBox", "0 0 42 21").unwrap();
        document.set_attribute(svg, "lang", "RU-ru").unwrap();
        for (selector, expected) in [
            ("[data-empty='']", true),
            ("[data-empty^='']", false),
            ("[data-empty$='']", false),
            ("[data-empty*='']", false),
            ("[data-empty~='']", false),
            ("[rel~='alternate next']", false),
            ("[rel~=next]", true),
            ("[REL~=tag]", true),
            ("[rel~=tag s]", false),
            ("[lang|=ru]", true),
            ("[lang|=r]", false),
            ("[data-name*=tag I]", true),
            ("[data-name*=tag]", false),
            ("[data-name$='я' i]", false),
            ("[href^='/docs/' i]", true),
            ("[href$='гид.html' i]", false),
            ("[href$='Гид.html']", true),
            ("[href*='Docs/Гид']", true),
            ("[href*=guide]", false),
        ] {
            let parsed = parse_selector(selector).expect(selector);
            assert_eq!(parsed.matches(&document, node), expected, "{selector}");
            let snapshot = parsed.snapshot();
            let roundtripped = parse_selector(&snapshot).unwrap();
            assert_eq!(
                roundtripped.matches(&document, node),
                expected,
                "{selector}"
            );
            assert_eq!(roundtripped.snapshot(), snapshot);
        }
        for (selector, expected) in [
            ("[viewBox]", true),
            ("[viewbox]", false),
            ("[lang|=ru]", false),
        ] {
            assert_eq!(
                parse_selector(selector).unwrap().matches(&document, svg),
                expected
            );
        }
        for invalid in ["[href i]", "[href^=]", "[href='a' x]", "[href='a' i s]"] {
            assert!(parse_selector(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn quirks_folds_only_ascii_in_class_and_id_selectors() {
        let mut keys = BTreeSet::new();
        for mode in [
            DocumentMode::Standards,
            DocumentMode::LimitedQuirks,
            DocumentMode::Quirks,
        ] {
            let mut document = Document::with_mode(mode);
            let node = document
                .append_new(document.root(), NodeKind::Element(ElementData::html("div")))
                .unwrap();
            document.set_attribute(node, "id", "Card").unwrap();
            document.set_attribute(node, "class", "wide Яркий").unwrap();
            let matches = |s| parse_selector(s).unwrap().matches(&document, node);
            assert!(matches("#Card.wide"));
            assert_eq!(matches("#card"), mode == DocumentMode::Quirks);
            assert_eq!(matches(":not(.WIDE)"), mode != DocumentMode::Quirks);
            assert!(!matches(".яркий"));
            assert!(!matches("[id='card']"));
            assert!(!matches("[class='WIDE Яркий']"));
            assert!(keys.insert(style_sharing_key(&document, node).unwrap()));
        }
    }

    #[test]
    fn selector_representation_tracks_specificity_and_matching() {
        let selector = parse_selector("div.card#hero").unwrap();
        let (document, node) =
            document_with_element("div", &[("id", "hero"), ("class", "card featured")]);

        assert_eq!(
            selector.specificity(),
            Specificity {
                ids: 1,
                classes: 1,
                types: 1,
            }
        );
        assert!(selector.matches(&document, node));
        assert_eq!(selector.invalidation_key().id.as_deref(), Some("hero"));
    }

    #[test]
    fn direction_and_negation_require_valid_arguments_and_use_selector_specificity() {
        let (document, node) = document_with_element("div", &[("dir", "RTL"), ("class", "card")]);
        for source in [
            ":DIR( rtl )",
            ":not(:dir(ltr), #other)",
            ":not(:dir(unknown))",
        ] {
            assert!(
                parse_selector(source).unwrap().matches(&document, node),
                "{source}"
            );
        }
        for source in [":dir(unknown)", ":not(:dir(rtl), #other)", ":not(div.card)"] {
            assert!(
                !parse_selector(source).unwrap().matches(&document, node),
                "{source}"
            );
        }
        for source in [
            ":dir()",
            ":dir(\"rtl\")",
            ":dir(rtl ltr)",
            ":not()",
            ":not(div > span)",
            ":not(.card, :unsupported)",
        ] {
            assert!(parse_selector(source).is_none(), "{source}");
        }
        let too_deep = format!("{}div{}", ":not(".repeat(9), ")".repeat(9),);
        assert!(parse_selector(&too_deep).is_none());
        assert_eq!(
            parse_selector("div:not(.card, #other):dir(ltr)")
                .unwrap()
                .specificity(),
            Specificity {
                ids: 1,
                classes: 1,
                types: 1
            },
        );
    }

    #[test]
    fn cascade_prefers_specific_rule_then_inline_style() {
        let (document, node) = document_with_element(
            "div",
            &[
                ("id", "hero"),
                ("class", "card"),
                ("style", "background:#000000"),
            ],
        );
        let stylesheet = Stylesheet::parse(
            StyleSource::author(1, "test"),
            ".card { background:#112233; } #hero { background:#445566; }",
        );
        let styles = StyleSet {
            stylesheets: vec![stylesheet],
        };

        let style = computed_style(&document, node, &styles);
        assert_eq!(style.background, Color::BLACK);
    }

    #[test]
    fn later_rule_wins_when_specificity_is_equal() {
        let (document, node) = document_with_element("div", &[("class", "card")]);
        let stylesheet = Stylesheet::parse(
            StyleSource::author(1, "test"),
            ".card { width:10px; } .card { width:20px; }",
        );
        let styles = StyleSet {
            stylesheets: vec![stylesheet],
        };

        assert_eq!(computed_style(&document, node, &styles).width, Some(20.0));
    }

    #[test]
    fn style_element_becomes_an_author_stylesheet() {
        let document = rarog_dom_document_from_parts();
        let styles = StyleSet::for_document(&document.0);
        let style = computed_style(&document.0, document.1, &styles);

        assert_eq!(style.width, Some(42.0));
    }

    #[test]
    fn dom_mutations_produce_granular_dirty_flags() {
        let (mut document, node) = document_with_element("div", &[]);
        let generation = document.generation();
        document.set_attribute(node, "class", "card").unwrap();

        let invalidation = InvalidationSet::from_document_since(&document, generation);
        assert_eq!(
            invalidation.entries.get(&node),
            Some(&DirtyFlags::STYLE_LAYOUT_PAINT)
        );
        assert_eq!(invalidation.through_generation, document.generation());
    }

    #[test]
    fn relative_font_sizes_use_the_parent_and_stay_within_the_render_limit() {
        let (mut document, element) = document_with_element("div", &[("style", "font-size: 32px")]);
        let mut attributes = BTreeMap::new();
        attributes.insert("style".into(), "font-size: .5em; font-size: -1em".into());
        let child = document
            .append_new(
                element,
                NodeKind::Element(ElementData::html("span").with_attributes(attributes)),
            )
            .unwrap();
        let styles = StyleSet::default();
        assert_eq!(computed_style(&document, child, &styles).font_size, 16.0);
        document
            .set_attribute(child, "style", "font-size: 1e38em")
            .unwrap();
        assert_eq!(
            computed_style(&document, child, &styles).font_size,
            MAX_FONT_SIZE_PX
        );
    }

    #[test]
    fn font_weight_cascades_and_resolves_relative_and_css_wide_values() {
        let (mut document, parent) =
            document_with_element("div", &[("style", "font-weight: 537.5")]);
        let child = document
            .append_new(parent, NodeKind::Element(ElementData::html("strong")))
            .unwrap();
        let styles = StyleSet::for_document(&document);
        assert_eq!(computed_style(&document, child, &styles).font_weight, 700.0);
        for (declaration, expected) in [
            ("font-weight: inherit", 537.5),
            ("font-weight: unset", 537.5),
            ("font-weight: initial", 400.0),
            ("font-weight: lighter", 100.0),
            ("font-weight: 800; font-weight: 1001", 800.0),
            ("font-weight: bold; font-weight: 10px", 700.0),
            ("font-weight: normal; font-weight: 500 700", 400.0),
        ] {
            document.set_attribute(child, "style", declaration).unwrap();
            assert_eq!(
                computed_style(&document, child, &styles).font_weight,
                expected,
                "{declaration}",
            );
        }
    }

    #[test]
    fn text_align_cascades_and_inherits_the_containing_alignment() {
        let (mut document, parent) = document_with_element("div", &[("style", "text-align:RIGHT")]);
        let child = document
            .append_new(parent, NodeKind::Element(ElementData::html("p")))
            .unwrap();
        let styles = StyleSet::default();
        for (declaration, alignment) in [
            ("text-align: inherit", TextAlign::Right),
            ("text-align: unset", TextAlign::Right),
            ("text-align: initial", TextAlign::Left),
            (
                "text-align: /**/ CeNtEr; text-align: left right",
                TextAlign::Center,
            ),
        ] {
            document.set_attribute(child, "style", declaration).unwrap();
            assert_eq!(
                computed_style(&document, child, &styles).text_align,
                alignment
            );
        }
    }

    #[test]
    fn class_matching_and_style_sharing_use_only_ascii_whitespace() {
        let (document, node) =
            document_with_element("div", &[("class", "x\u{a0}ready\u{c}active")]);
        let styles = StyleSet {
            stylesheets: vec![Stylesheet::parse(
                StyleSource::author(1, "test"),
                ".active { width:10px } .ready { width:20px }",
            )],
        };
        assert_eq!(computed_style(&document, node, &styles).width, Some(10.0));
        assert_eq!(
            style_sharing_key(&document, node).unwrap().classes,
            BTreeSet::from(["x\u{a0}ready".to_owned(), "active".to_owned()])
        );
    }

    #[test]
    fn style_sharing_key_canonicalizes_class_order() {
        let mut document = Document::new();
        let mut first_attributes = BTreeMap::new();
        first_attributes.insert("class".into(), "card featured".into());
        first_attributes.insert("style".into(), "width:10px".into());
        let first = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::html("div").with_attributes(first_attributes)),
            )
            .unwrap();

        let mut second_attributes = BTreeMap::new();
        second_attributes.insert("class".into(), "featured card card".into());
        second_attributes.insert("style".into(), "width:10px".into());
        let second = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::html("div").with_attributes(second_attributes)),
            )
            .unwrap();

        assert_eq!(
            style_sharing_key(&document, first),
            style_sharing_key(&document, second)
        );
    }

    #[test]
    fn relational_dependencies_disable_local_style_sharing() {
        let mut stylesheet =
            Stylesheet::parse(StyleSource::author(1, "test"), ".target { width:10px; }");
        stylesheet.rules[0].dependencies.push(SelectorDependency {
            trigger: SelectorInvalidationKey {
                tag: None,
                id: None,
                classes: BTreeSet::from(["theme".into()]),
                attributes: BTreeSet::new(),
            },
            scope: SelectorDependencyScope::Descendants,
        });
        let styles = StyleSet {
            stylesheets: vec![stylesheet],
        };

        assert!(!styles.local_style_sharing_safe());
        assert_eq!(styles.invalidation_dependencies().entries().len(), 1);
    }

    #[test]
    fn descendant_dependency_invalidates_subtree_when_trigger_class_is_removed() {
        let mut document = Document::new();
        let mut parent_attributes = BTreeMap::new();
        parent_attributes.insert("class".into(), "theme".into());
        let parent = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::html("section").with_attributes(parent_attributes)),
            )
            .unwrap();
        let child = document
            .append_new(parent, NodeKind::Element(ElementData::html("div")))
            .unwrap();
        let grandchild = document
            .append_new(child, NodeKind::Element(ElementData::html("span")))
            .unwrap();
        let generation = document.generation();
        document.remove_attribute(parent, "class").unwrap();

        let mut dependencies = SelectorInvalidationDependencies::new();
        dependencies.register(SelectorDependency {
            trigger: SelectorInvalidationKey {
                tag: None,
                id: None,
                classes: BTreeSet::from(["theme".into()]),
                attributes: BTreeSet::new(),
            },
            scope: SelectorDependencyScope::Descendants,
        });
        let invalidation = InvalidationSet::from_document_since_with_dependencies(
            &document,
            generation,
            &dependencies,
        );

        assert_eq!(
            invalidation.entries.get(&child),
            Some(&DirtyFlags::STYLE_LAYOUT_PAINT)
        );
        assert_eq!(
            invalidation.entries.get(&grandchild),
            Some(&DirtyFlags::STYLE_LAYOUT_PAINT)
        );
    }

    #[test]
    fn sibling_dependency_invalidates_following_sibling_subtrees() {
        let mut document = Document::new();
        let mut trigger_attributes = BTreeMap::new();
        trigger_attributes.insert("id".into(), "lead".into());
        let trigger = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::html("div").with_attributes(trigger_attributes)),
            )
            .unwrap();
        let sibling = document
            .append_new(document.root(), NodeKind::Element(ElementData::html("div")))
            .unwrap();
        let nested = document
            .append_new(sibling, NodeKind::Element(ElementData::html("span")))
            .unwrap();
        let trailing = document
            .append_new(document.root(), NodeKind::Element(ElementData::html("div")))
            .unwrap();
        let generation = document.generation();
        document.remove_attribute(trigger, "id").unwrap();

        let mut dependencies = SelectorInvalidationDependencies::new();
        dependencies.register(SelectorDependency {
            trigger: SelectorInvalidationKey {
                tag: None,
                id: Some("lead".into()),
                classes: BTreeSet::new(),
                attributes: BTreeSet::new(),
            },
            scope: SelectorDependencyScope::FollowingSiblings,
        });
        let invalidation = InvalidationSet::from_document_since_with_dependencies(
            &document,
            generation,
            &dependencies,
        );

        for node in [sibling, nested, trailing] {
            assert_eq!(
                invalidation.entries.get(&node),
                Some(&DirtyFlags::STYLE_LAYOUT_PAINT)
            );
        }
    }

    #[test]
    fn malformed_non_ascii_hex_color_is_rejected_without_panicking() {
        assert_eq!(parse_color("#aéabc"), None);
    }

    #[test]
    fn parses_css_edge_shorthand() {
        assert_eq!(
            parse_edge_sizes("1px 2px 3px 4px"),
            Some(EdgeSizes::new(1.0, 2.0, 3.0, 4.0))
        );
        assert_eq!(
            parse_edge_sizes("8px 16px"),
            Some(EdgeSizes::new(8.0, 16.0, 8.0, 16.0))
        );
    }

    fn rarog_dom_document_from_parts() -> (Document, NodeId) {
        let mut document = Document::new();
        let style = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::html("style")),
            )
            .unwrap();
        document
            .append_new(style, NodeKind::Text(".card { width:42px; }".into()))
            .unwrap();
        let mut attributes = BTreeMap::new();
        attributes.insert("class".into(), "card".into());
        let target = document
            .append_new(
                document.root(),
                NodeKind::Element(ElementData::html("div").with_attributes(attributes)),
            )
            .unwrap();
        (document, target)
    }
}

#[cfg(test)]
mod finite_geometry_tests {
    use super::*;

    #[test]
    fn detached_mutations_do_not_dirty_the_connected_document() {
        let mut document = Document::new();
        let detached = document
            .create_node(NodeKind::Element(rarog_dom::ElementData::html("div")))
            .unwrap();
        let generation = document.generation();
        document.set_attribute(detached, "class", "card").unwrap();

        let invalidation = InvalidationSet::from_document_since(&document, generation);
        assert!(invalidation.entries.is_empty());

        document.append_child(document.root(), detached).unwrap();
        let invalidation = InvalidationSet::from_document_since(&document, generation);
        assert!(invalidation.entries.contains_key(&detached));
    }

    #[test]
    fn ascii_keyword_values_remain_case_insensitive() {
        let declarations = parse_declarations(
            "display:FlOw-RoOt;vertical-align:TOP;color:BlAcK;width:AuTo;max-width:NoNe;margin-top:InItIaL",
        );

        assert!(declarations.contains(&Declaration {
            property: PropertyId::Display,
            value: PropertyValue::Display(DisplayValue::FlowRoot),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::VerticalAlign,
            value: PropertyValue::VerticalAlign(VerticalAlign::Top),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::Color,
            value: PropertyValue::Color(Color::BLACK),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::Width,
            value: PropertyValue::Auto,
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::MaxWidth,
            value: PropertyValue::NoneKeyword,
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::MarginTop,
            value: PropertyValue::CssWide(CssWideKeyword::Initial),
            important: false,
        }));
    }

    #[test]
    fn align_content_parses_bounded_flex_line_distribution_values() {
        let declarations = parse_declarations(
            "align-content:normal;align-content:stretch;align-content:flex-start;align-content:flex-end;align-content:center;align-content:space-between;align-content:space-around;align-content:space-evenly",
        );
        for value in [
            AlignContent::Normal,
            AlignContent::Stretch,
            AlignContent::FlexStart,
            AlignContent::FlexEnd,
            AlignContent::Center,
            AlignContent::SpaceBetween,
            AlignContent::SpaceAround,
            AlignContent::SpaceEvenly,
        ] {
            assert!(declarations.contains(&Declaration {
                property: PropertyId::AlignContent,
                value: PropertyValue::AlignContent(value),
                important: false,
            }));
        }

        assert_eq!(
            parse_declarations("align-content:NoRmAl"),
            vec![Declaration {
                property: PropertyId::AlignContent,
                value: PropertyValue::AlignContent(AlignContent::Normal),
                important: false,
            }]
        );
        assert!(parse_declarations("align-content:baseline").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.align_content, AlignContent::Normal);
        apply_property_value(
            &mut style,
            PropertyId::AlignContent,
            PropertyValue::AlignContent(AlignContent::SpaceBetween),
        );
        assert_eq!(style.align_content, AlignContent::SpaceBetween);
    }

    #[test]
    fn flex_direction_parses_horizontal_directions_only() {
        assert_eq!(
            parse_declarations("flex-direction:row"),
            vec![Declaration {
                property: PropertyId::FlexDirection,
                value: PropertyValue::FlexDirection(FlexDirection::Row),
                important: false,
            }]
        );
        assert_eq!(
            parse_declarations("flex-direction:RoW-ReVeRsE"),
            vec![Declaration {
                property: PropertyId::FlexDirection,
                value: PropertyValue::FlexDirection(FlexDirection::RowReverse),
                important: false,
            }]
        );
        assert!(parse_declarations("flex-direction:column").is_empty());
        assert!(parse_declarations("flex-direction:column-reverse").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.flex_direction, FlexDirection::Row);
        apply_property_value(
            &mut style,
            PropertyId::FlexDirection,
            PropertyValue::FlexDirection(FlexDirection::RowReverse),
        );
        assert_eq!(style.flex_direction, FlexDirection::RowReverse);
    }

    #[test]
    fn grid_self_alignment_properties_parse_bounded_values() {
        let declarations = parse_declarations(
            "justify-self:auto;justify-self:stretch;justify-self:start;justify-self:end;justify-self:center;align-self:start;align-self:end",
        );
        for value in [
            JustifySelf::Auto,
            JustifySelf::Stretch,
            JustifySelf::Start,
            JustifySelf::End,
            JustifySelf::Center,
        ] {
            assert!(declarations.contains(&Declaration {
                property: PropertyId::JustifySelf,
                value: PropertyValue::JustifySelf(value),
                important: false,
            }));
        }
        assert!(declarations.contains(&Declaration {
            property: PropertyId::AlignSelf,
            value: PropertyValue::AlignSelf(AlignSelf::FlexStart),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::AlignSelf,
            value: PropertyValue::AlignSelf(AlignSelf::FlexEnd),
            important: false,
        }));
        assert!(parse_declarations("justify-self:baseline").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.justify_self, JustifySelf::Auto);
        apply_property_value(
            &mut style,
            PropertyId::JustifySelf,
            PropertyValue::JustifySelf(JustifySelf::Center),
        );
        assert_eq!(style.justify_self, JustifySelf::Center);
    }

    #[test]
    fn grid_justify_items_parses_bounded_default_alignment() {
        let declarations = parse_declarations(
            "justify-items:normal;justify-items:stretch;justify-items:start;justify-items:end;justify-items:center",
        );
        for value in [
            JustifyItems::Normal,
            JustifyItems::Stretch,
            JustifyItems::Start,
            JustifyItems::End,
            JustifyItems::Center,
        ] {
            assert!(declarations.contains(&Declaration {
                property: PropertyId::JustifyItems,
                value: PropertyValue::JustifyItems(value),
                important: false,
            }));
        }
        assert!(parse_declarations("justify-items:legacy").is_empty());
        assert!(parse_declarations("justify-items:baseline").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.justify_items, JustifyItems::Normal);
        apply_property_value(
            &mut style,
            PropertyId::JustifyItems,
            PropertyValue::JustifyItems(JustifyItems::Center),
        );
        assert_eq!(style.justify_items, JustifyItems::Center);
    }

    #[test]
    fn bounded_grid_properties_parse_without_parser_owned_vectors() {
        let declarations = parse_declarations(
            "display:grid;grid-template-columns:40px 60px;grid-template-rows:20px 30px;grid-column-start:2;grid-row-start:1;grid-column-end:SpAn 2;grid-row-end:auto",
        );
        assert!(declarations.contains(&Declaration {
            property: PropertyId::Display,
            value: PropertyValue::Display(DisplayValue::Grid),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::GridTemplateColumns,
            value: PropertyValue::GridTracks(GridTrackList::from_sizes(&[40.0, 60.0]).unwrap()),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::GridTemplateRows,
            value: PropertyValue::GridTracks(GridTrackList::from_sizes(&[20.0, 30.0]).unwrap()),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::GridColumnStart,
            value: PropertyValue::GridLineStart(Some(2)),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::GridColumnSpan,
            value: PropertyValue::GridSpan(2),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::GridRowSpan,
            value: PropertyValue::GridSpan(1),
            important: false,
        }));
    }

    #[test]
    fn bounded_grid_auto_tracks_parse_into_computed_track_metadata() {
        assert_eq!(
            parse_declarations("grid-template-columns:auto 40px AUTO"),
            vec![Declaration {
                property: PropertyId::GridTemplateColumns,
                value: PropertyValue::GridTracks(
                    GridTrackList::from_tracks(&[
                        GridTrackSize::Auto,
                        GridTrackSize::Fixed(40.0),
                        GridTrackSize::Auto,
                    ])
                    .unwrap(),
                ),
                important: false,
            }]
        );
    }

    #[test]
    fn bounded_grid_content_sized_tracks_parse_into_computed_metadata() {
        assert_eq!(
            parse_declarations("grid-template-columns:min-content MAX-CONTENT auto"),
            vec![Declaration {
                property: PropertyId::GridTemplateColumns,
                value: PropertyValue::GridTracks(
                    GridTrackList::from_tracks(&[
                        GridTrackSize::MinContent,
                        GridTrackSize::MaxContent,
                        GridTrackSize::Auto,
                    ])
                    .unwrap(),
                ),
                important: false,
            }]
        );
    }

    #[test]
    fn bounded_grid_fraction_tracks_parse_into_computed_track_metadata() {
        assert_eq!(
            parse_declarations("grid-template-columns:1fr 2.5FR auto 40px"),
            vec![Declaration {
                property: PropertyId::GridTemplateColumns,
                value: PropertyValue::GridTracks(
                    GridTrackList::from_tracks(&[
                        GridTrackSize::Fraction(1.0),
                        GridTrackSize::Fraction(2.5),
                        GridTrackSize::Auto,
                        GridTrackSize::Fixed(40.0),
                    ])
                    .unwrap(),
                ),
                important: false,
            }]
        );

        for rejected in ["fr", "-1fr", "NaNfr", "inffr", "1frx"] {
            assert!(
                parse_declarations(&format!("grid-template-columns:{rejected}")).is_empty(),
                "{rejected}"
            );
        }
    }

    #[test]
    fn unsupported_grid_track_and_line_syntax_fails_closed() {
        assert!(parse_declarations("grid-template-columns:minmax(10px, 1fr)").is_empty());
        assert!(parse_declarations("grid-template-rows:repeat(2, 20px)").is_empty());
        assert!(parse_declarations("grid-column-start:-1").is_empty());
        assert!(parse_declarations("grid-column-end:3").is_empty());
        assert!(parse_declarations("grid-row-end:span 0").is_empty());

        let too_many = "10px 10px 10px 10px 10px 10px 10px 10px 10px";
        assert!(parse_declarations(&format!("grid-template-columns:{too_many}")).is_empty());
    }

    #[test]
    fn bounded_css_component_parsers_fail_closed_past_supported_arity() {
        assert!(parse_grid_track_list("1px 2px 3px 4px 5px 6px 7px 8px 9px").is_none());
        assert!(parse_edge_sizes("1px 2px 3px 4px 5px").is_none());

        let mut declarations = Vec::new();
        push_gap_shorthand(&mut declarations, "1px 2px 3px", false);
        assert!(declarations.is_empty());
    }

    #[test]
    fn flex_wrap_parses_nowrap_wrap_and_wrap_reverse() {
        for value in [FlexWrap::NoWrap, FlexWrap::Wrap, FlexWrap::WrapReverse] {
            let source = match value {
                FlexWrap::NoWrap => "flex-wrap:NoWrAp",
                FlexWrap::Wrap => "flex-wrap:wrap",
                FlexWrap::WrapReverse => "flex-wrap:wrap-reverse",
            };
            assert_eq!(
                parse_declarations(source),
                vec![Declaration {
                    property: PropertyId::FlexWrap,
                    value: PropertyValue::FlexWrap(value),
                    important: false,
                }]
            );
        }
        assert!(parse_declarations("flex-wrap:reverse").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.flex_wrap, FlexWrap::NoWrap);
        apply_property_value(
            &mut style,
            PropertyId::FlexWrap,
            PropertyValue::FlexWrap(FlexWrap::WrapReverse),
        );
        assert_eq!(style.flex_wrap, FlexWrap::WrapReverse);
    }

    #[test]
    fn align_self_parses_auto_and_bounded_cross_axis_overrides() {
        let declarations = parse_declarations(
            "align-self:auto;align-self:flex-start;align-self:flex-end;align-self:center;align-self:stretch",
        );
        for value in [
            AlignSelf::Auto,
            AlignSelf::FlexStart,
            AlignSelf::FlexEnd,
            AlignSelf::Center,
            AlignSelf::Stretch,
        ] {
            assert!(declarations.contains(&Declaration {
                property: PropertyId::AlignSelf,
                value: PropertyValue::AlignSelf(value),
                important: false,
            }));
        }

        let normal = parse_declarations("align-self:NoRmAl");
        assert_eq!(
            normal,
            vec![Declaration {
                property: PropertyId::AlignSelf,
                value: PropertyValue::AlignSelf(AlignSelf::Stretch),
                important: false,
            }]
        );
        assert!(parse_declarations("align-self:baseline").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.align_self, AlignSelf::Auto);
        apply_property_value(
            &mut style,
            PropertyId::AlignSelf,
            PropertyValue::AlignSelf(AlignSelf::FlexEnd),
        );
        assert_eq!(style.align_self, AlignSelf::FlexEnd);
    }

    #[test]
    fn align_items_parses_bounded_cross_axis_values() {
        let declarations = parse_declarations(
            "align-items:flex-start;align-items:flex-end;align-items:center;align-items:stretch",
        );
        for value in [
            AlignItems::FlexStart,
            AlignItems::FlexEnd,
            AlignItems::Center,
            AlignItems::Stretch,
        ] {
            assert!(declarations.contains(&Declaration {
                property: PropertyId::AlignItems,
                value: PropertyValue::AlignItems(value),
                important: false,
            }));
        }

        let normal = parse_declarations("align-items:NoRmAl");
        assert_eq!(
            normal,
            vec![Declaration {
                property: PropertyId::AlignItems,
                value: PropertyValue::AlignItems(AlignItems::Stretch),
                important: false,
            }]
        );
        assert!(parse_declarations("align-items:baseline").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.align_items, AlignItems::Stretch);
        apply_property_value(
            &mut style,
            PropertyId::AlignItems,
            PropertyValue::AlignItems(AlignItems::Center),
        );
        assert_eq!(style.align_items, AlignItems::Center);
    }

    #[test]
    fn gap_shorthand_and_longhands_parse_to_non_negative_used_lengths() {
        let declarations = parse_declarations("gap:6px 10px");
        assert_eq!(
            declarations,
            vec![
                Declaration {
                    property: PropertyId::RowGap,
                    value: PropertyValue::Length(6.0),
                    important: false,
                },
                Declaration {
                    property: PropertyId::ColumnGap,
                    value: PropertyValue::Length(10.0),
                    important: false,
                },
            ]
        );

        let normal = parse_declarations("row-gap:normal;column-gap:12px");
        assert!(normal.contains(&Declaration {
            property: PropertyId::RowGap,
            value: PropertyValue::Length(0.0),
            important: false,
        }));
        assert!(normal.contains(&Declaration {
            property: PropertyId::ColumnGap,
            value: PropertyValue::Length(12.0),
            important: false,
        }));

        assert!(parse_declarations("gap:-1px").is_empty());
        assert!(parse_declarations("gap:1px 2px 3px").is_empty());

        let mut style = ComputedStyle::default();
        assert_eq!(style.row_gap, 0.0);
        assert_eq!(style.column_gap, 0.0);
        apply_property_value(
            &mut style,
            PropertyId::ColumnGap,
            PropertyValue::Length(14.0),
        );
        assert_eq!(style.column_gap, 14.0);
    }

    #[test]
    fn justify_content_parses_supported_main_axis_values() {
        let declarations = parse_declarations(
            "justify-content:normal;justify-content:stretch;justify-content:flex-start;justify-content:flex-end;justify-content:center;justify-content:space-between;justify-content:space-around;justify-content:space-evenly",
        );
        for value in [
            JustifyContent::Normal,
            JustifyContent::Stretch,
            JustifyContent::FlexStart,
            JustifyContent::FlexEnd,
            JustifyContent::Center,
            JustifyContent::SpaceBetween,
            JustifyContent::SpaceAround,
            JustifyContent::SpaceEvenly,
        ] {
            assert!(declarations.contains(&Declaration {
                property: PropertyId::JustifyContent,
                value: PropertyValue::JustifyContent(value),
                important: false,
            }));
        }

        let normal = parse_declarations("justify-content:NoRmAl");
        assert_eq!(
            normal,
            vec![Declaration {
                property: PropertyId::JustifyContent,
                value: PropertyValue::JustifyContent(JustifyContent::Normal),
                important: false,
            }]
        );

        let mut style = ComputedStyle::default();
        assert_eq!(style.justify_content, JustifyContent::Normal);
        apply_property_value(
            &mut style,
            PropertyId::JustifyContent,
            PropertyValue::JustifyContent(JustifyContent::SpaceAround),
        );
        assert_eq!(style.justify_content, JustifyContent::SpaceAround);
    }

    #[test]
    fn flex_factors_parse_as_finite_non_negative_numbers() {
        let declarations = parse_declarations("flex-grow:2.5;flex-shrink:0");
        assert!(declarations.contains(&Declaration {
            property: PropertyId::FlexGrow,
            value: PropertyValue::Number(2.5),
            important: false,
        }));
        assert!(declarations.contains(&Declaration {
            property: PropertyId::FlexShrink,
            value: PropertyValue::Number(0.0),
            important: false,
        }));

        let rejected =
            parse_declarations("flex-grow:-1;flex-shrink:NaN;flex-grow:1px;flex-shrink:inf");
        assert!(rejected.is_empty());

        let mut style = ComputedStyle::default();
        apply_property_value(&mut style, PropertyId::FlexGrow, PropertyValue::Number(2.5));
        apply_property_value(
            &mut style,
            PropertyId::FlexShrink,
            PropertyValue::Number(0.25),
        );
        assert_eq!(style.flex_grow, 2.5);
        assert_eq!(style.flex_shrink, 0.25);
    }

    #[test]
    fn display_flex_is_parsed_and_sets_a_distinct_computed_state() {
        let declarations = parse_declarations("display:FlEx");
        assert!(declarations.contains(&Declaration {
            property: PropertyId::Display,
            value: PropertyValue::Display(DisplayValue::Flex),
            important: false,
        }));

        let mut style = ComputedStyle::default();
        apply_property_value(
            &mut style,
            PropertyId::Display,
            PropertyValue::Display(DisplayValue::Flex),
        );
        assert!(style.display_flex);
        assert!(!style.display_none);
        assert!(!style.display_inline);
        assert!(!style.establishes_bfc);
    }

    #[test]
    fn non_finite_lengths_are_rejected() {
        assert_eq!(parse_px("NaNpx"), None);
        assert_eq!(parse_px("infpx"), None);
        assert_eq!(parse_px("-infpx"), None);
        assert_eq!(parse_px("12px"), Some(12.0));
    }
}
