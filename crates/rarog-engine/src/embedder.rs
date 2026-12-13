use super::{
    ControlPresentation, DEFAULT_MAX_CSS_RULES, DEFAULT_MAX_DISPLAY_COMMANDS,
    DEFAULT_MAX_DOM_DEPTH, DEFAULT_MAX_DOM_NODES, DEFAULT_MAX_FRAGMENTS, DEFAULT_MAX_TEXT_SCALARS,
    ImageDecodeCompletion, IncrementalReport, RenderError, RenderLimits, RenderObservability,
    RenderOptions, RenderSession, validate_viewport_size,
};
use rarog_compositor::{
    DisplayListRevision, FrameCause, FrameDecision, FramePlanner, FramePlannerError,
    FrameRequestId, FrameRequestReasons, FrameScheduler, FrameSchedulerError,
    ScheduledFrameRequest, SurfaceSize,
};
use rarog_dom::{Document, ElementData, Namespace, NodeId, NodeKind};
use rarog_fetch::{FetchLimits, FetchRequest, FetchResponse, NetworkRequest};
use rarog_paint::{
    DamageRegion, DisplayList, Framebuffer, FramebufferError, MAX_FRAMEBUFFER_PIXELS,
};
use rarog_platform::{NullPlatformHost, PlatformCapabilities, PlatformHost};
use rarog_resources::{
    ImageDecodeOutcome, ImageDecodeRequestId, ImageDecodeReservation, ImageDecodeWork,
    ImageResourceStore,
};
use rarog_scroll::{ScrollDelta, ScrollNodeId, ScrollTree, ScrollTreeError};
use rarog_types::{Color, Point, Rect, Size};
use rarog_url::{Origin, WebUrl};
use std::fmt;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

mod activation;
mod document_encoding;
mod focus;
mod forms;
mod fragment_navigation;
mod redirects;
mod subresources;
pub use forms::FormInputOutcome;
use redirects::{document_fetch_request, validate_navigation_response_url};
pub use subresources::{DocumentSubresource, DocumentSubresourceError, DocumentSubresourceId};

pub const DEFAULT_MAX_DOCUMENT_SOURCE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BaseUrl(String);

impl BaseUrl {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn about_blank() -> Self {
        Self("about:blank".into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for BaseUrl {
    fn default() -> Self {
        Self::about_blank()
    }
}

impl From<&str> for BaseUrl {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for BaseUrl {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestDestination {
    Document,
    Style,
    Image,
    Script,
    Font,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceRequest {
    pub url: BaseUrl,
    pub destination: RequestDestination,
}

impl ResourceRequest {
    pub fn new(url: impl Into<BaseUrl>, destination: RequestDestination) -> Self {
        Self {
            url: url.into(),
            destination,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationRequest {
    pub url: BaseUrl,
    pub user_initiated: bool,
}

impl NavigationRequest {
    pub fn new(url: impl Into<BaseUrl>) -> Self {
        Self {
            url: url.into(),
            user_initiated: false,
        }
    }

    pub fn with_user_initiated(mut self, user_initiated: bool) -> Self {
        self.user_initiated = user_initiated;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NavigationId(u64);

impl NavigationId {
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationTransportRequest {
    exchange: NavigationExchangeId,
    request: NetworkRequest,
}

impl NavigationTransportRequest {
    pub const fn navigation(&self) -> NavigationId {
        self.exchange.navigation
    }

    pub const fn exchange(&self) -> NavigationExchangeId {
        self.exchange
    }

    pub fn request(&self) -> &NetworkRequest {
        &self.request
    }

    pub fn into_parts(self) -> (NavigationId, NetworkRequest) {
        (self.exchange.navigation, self.request)
    }
}

/// Identifies one exchange of an active navigation, including its initial request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavigationExchangeId {
    navigation: NavigationId,
    hop: usize,
}

impl NavigationExchangeId {
    pub const fn is_initial(self) -> bool {
        self.hop == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigationProgress {
    Complete(NavigationCompletion),
    Follow(NavigationTransportRequest),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationStart {
    transport: NavigationTransportRequest,
    superseded: Option<NavigationId>,
}

impl NavigationStart {
    pub fn transport(&self) -> &NavigationTransportRequest {
        &self.transport
    }

    pub const fn superseded(&self) -> Option<NavigationId> {
        self.superseded
    }

    pub fn into_parts(self) -> (NavigationTransportRequest, Option<NavigationId>) {
        (self.transport, self.superseded)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigationStartOutcome {
    Started(Box<NavigationStart>),
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationErrorKind {
    InvalidUrl,
    UnsupportedScheme,
    NavigationIdentitySpaceExhausted,
    DocumentScriptFailed,
    FetchPolicy,
    MissingResponseUrl,
    UnexpectedResponseUrl,
    InformationalResponse,
    NoDocumentResponse,
    RedirectUnsupported,
    InvalidRedirectLocation,
    RedirectBlocked,
    RedirectLoop,
    RedirectLimitExceeded,
    UnsupportedContentType,
    UnsupportedEncoding,
    InvalidDocumentEncoding,
    DocumentSourceLimitExceeded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationError {
    kind: NavigationErrorKind,
    message: String,
}

impl NavigationError {
    fn new(kind: NavigationErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub const fn kind(&self) -> NavigationErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for NavigationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for NavigationError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationCommit {
    navigation: NavigationId,
    url: WebUrl,
    status: u16,
    source_bytes: usize,
}

impl NavigationCommit {
    pub const fn navigation(&self) -> NavigationId {
        self.navigation
    }

    pub fn url(&self) -> &WebUrl {
        &self.url
    }

    pub const fn status(&self) -> u16 {
        self.status
    }

    pub const fn source_bytes(&self) -> usize {
        self.source_bytes
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigationCompletion {
    Committed(NavigationCommit),
    Failed(NavigationError),
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationCancelOutcome {
    Cancelled,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestDisposition {
    ForwardToEmbedder,
    Blocked,
}

pub trait HostPolicy: Send + Sync {
    fn allow_navigation(&self, _view: ViewId, _request: &NavigationRequest) -> bool {
        true
    }

    fn allow_resource_request(&self, _view: ViewId, _request: &ResourceRequest) -> bool {
        true
    }
}

#[derive(Default)]
pub struct AllowAllHostPolicy;

impl HostPolicy for AllowAllHostPolicy {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStatus {
    Initial,
    ViewportRebuild,
    Incremental(IncrementalReport),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewEvent {
    DocumentLoaded {
        view: ViewId,
        base_url: BaseUrl,
        source_bytes: usize,
    },
    NavigationRequested {
        view: ViewId,
        request: NavigationRequest,
    },
    NavigationBlocked {
        view: ViewId,
        request: NavigationRequest,
    },
    NavigationStarted {
        view: ViewId,
        navigation: NavigationId,
        url: WebUrl,
    },
    NavigationSuperseded {
        view: ViewId,
        navigation: NavigationId,
        url: WebUrl,
    },
    NavigationCancelled {
        view: ViewId,
        navigation: NavigationId,
        url: WebUrl,
    },
    NavigationCommitted {
        view: ViewId,
        commit: NavigationCommit,
    },
    NavigationFailed {
        view: ViewId,
        navigation: NavigationId,
        url: WebUrl,
        error: NavigationError,
    },
    ResourceRequested {
        view: ViewId,
        request: ResourceRequest,
    },
    ResourceBlocked {
        view: ViewId,
        request: ResourceRequest,
    },
    FrameRendered {
        view: ViewId,
        viewport: Size,
        status: FrameStatus,
    },
}

pub trait EventSink: Send + Sync {
    fn on_event(&self, event: &ViewEvent);
}

#[derive(Default)]
pub struct NullEventSink;

impl EventSink for NullEventSink {
    fn on_event(&self, _event: &ViewEvent) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceBudget {
    pub max_document_source_bytes: usize,
    pub max_viewport_pixels: u64,
    pub max_dom_nodes: usize,
    pub max_dom_depth: usize,
    pub max_text_scalars: usize,
    pub max_css_rules: usize,
    pub max_fragments: usize,
    pub max_display_commands: usize,
}

impl Default for ResourceBudget {
    fn default() -> Self {
        Self {
            max_document_source_bytes: DEFAULT_MAX_DOCUMENT_SOURCE_BYTES,
            max_viewport_pixels: MAX_FRAMEBUFFER_PIXELS,
            max_dom_nodes: DEFAULT_MAX_DOM_NODES,
            max_dom_depth: DEFAULT_MAX_DOM_DEPTH,
            max_text_scalars: DEFAULT_MAX_TEXT_SCALARS,
            max_css_rules: DEFAULT_MAX_CSS_RULES,
            max_fragments: DEFAULT_MAX_FRAGMENTS,
            max_display_commands: DEFAULT_MAX_DISPLAY_COMMANDS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineError {
    InvalidResourceBudget,
    DocumentSourceLimitExceeded { bytes: usize, limit: usize },
    ViewportPixelLimitExceeded { pixels: u64, limit: u64 },
    NoDocumentLoaded,
    NoActiveRenderSession,
    ViewIdExhausted,
    FrameSchedule(FrameSchedulerError),
    Scroll(ScrollTreeError),
    Render(RenderError),
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidResourceBudget => formatter.write_str("engine resource budget is invalid"),
            Self::DocumentSourceLimitExceeded { bytes, limit } => {
                write!(
                    formatter,
                    "document source requires {bytes} bytes; limit is {limit}"
                )
            }
            Self::ViewportPixelLimitExceeded { pixels, limit } => {
                write!(
                    formatter,
                    "viewport requires {pixels} pixels; limit is {limit}"
                )
            }
            Self::NoDocumentLoaded => formatter.write_str("view has no loaded document"),
            Self::NoActiveRenderSession => formatter.write_str("view has no active render session"),
            Self::ViewIdExhausted => {
                formatter.write_str("engine view identifier space is exhausted")
            }
            Self::FrameSchedule(error) => write!(formatter, "{error}"),
            Self::Scroll(error) => write!(formatter, "{error}"),
            Self::Render(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<RenderError> for EngineError {
    fn from(error: RenderError) -> Self {
        Self::Render(error)
    }
}

impl From<FrameSchedulerError> for EngineError {
    fn from(error: FrameSchedulerError) -> Self {
        Self::FrameSchedule(error)
    }
}

impl From<ScrollTreeError> for EngineError {
    fn from(error: ScrollTreeError) -> Self {
        Self::Scroll(error)
    }
}

pub struct EngineBuilder {
    budget: ResourceBudget,
    host_policy: Arc<dyn HostPolicy>,
    event_sink: Arc<dyn EventSink>,
    platform_host: Arc<dyn PlatformHost>,
}

impl Default for EngineBuilder {
    fn default() -> Self {
        Self {
            budget: ResourceBudget::default(),
            host_policy: Arc::new(AllowAllHostPolicy),
            event_sink: Arc::new(NullEventSink),
            platform_host: Arc::new(NullPlatformHost),
        }
    }
}

impl EngineBuilder {
    pub fn resource_budget(mut self, budget: ResourceBudget) -> Self {
        self.budget = budget;
        self
    }

    pub fn host_policy<P>(mut self, policy: P) -> Self
    where
        P: HostPolicy + 'static,
    {
        self.host_policy = Arc::new(policy);
        self
    }

    pub fn event_sink<E>(mut self, sink: E) -> Self
    where
        E: EventSink + 'static,
    {
        self.event_sink = Arc::new(sink);
        self
    }

    pub fn platform_host<P>(mut self, host: P) -> Self
    where
        P: PlatformHost + 'static,
    {
        self.platform_host = Arc::new(host);
        self
    }

    pub fn platform_host_arc(mut self, host: Arc<dyn PlatformHost>) -> Self {
        self.platform_host = host;
        self
    }

    pub fn build(self) -> Result<Engine, EngineError> {
        if self.budget.max_document_source_bytes == 0
            || self.budget.max_viewport_pixels == 0
            || self.budget.max_dom_nodes == 0
            || self.budget.max_dom_depth == 0
            || self.budget.max_text_scalars == 0
            || self.budget.max_css_rules == 0
            || self.budget.max_fragments == 0
            || self.budget.max_display_commands == 0
            || self.budget.max_viewport_pixels > MAX_FRAMEBUFFER_PIXELS
        {
            return Err(EngineError::InvalidResourceBudget);
        }

        Ok(Engine {
            shared: Arc::new(EngineShared {
                budget: self.budget,
                host_policy: self.host_policy,
                event_sink: self.event_sink,
                platform_host: self.platform_host,
                next_view_id: AtomicU64::new(1),
            }),
        })
    }
}

struct EngineShared {
    budget: ResourceBudget,
    host_policy: Arc<dyn HostPolicy>,
    event_sink: Arc<dyn EventSink>,
    platform_host: Arc<dyn PlatformHost>,
    next_view_id: AtomicU64,
}

#[derive(Clone)]
pub struct Engine {
    shared: Arc<EngineShared>,
}

impl Engine {
    pub fn builder() -> EngineBuilder {
        EngineBuilder::default()
    }

    pub fn resource_budget(&self) -> ResourceBudget {
        self.shared.budget
    }

    pub fn platform_name(&self) -> &'static str {
        self.shared.platform_host.name()
    }

    pub fn platform_capabilities(&self) -> PlatformCapabilities {
        self.shared.platform_host.capabilities()
    }

    // `AtomicU64::try_update` requires Rust 1.95; the workspace MSRV is 1.85.
    #[allow(deprecated)]
    pub fn create_view(&self, options: ViewOptions) -> Result<View, EngineError> {
        let raw_id = self
            .shared
            .next_view_id
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .map_err(|_| EngineError::ViewIdExhausted)?;

        Ok(View {
            id: ViewId(raw_id),
            shared: Arc::clone(&self.shared),
            options,
            loaded: None,
            document_origin: None,
            next_navigation_id: 1,
            pending_navigation: None,
            document_subresources: subresources::DocumentSubresources::default(),
            form_text_input: None,
            activation_press: None,
            keyboard_focus: None,
            viewport: None,
            session: None,
            scroll_tree: None,
            pending_scroll_damage: DamageRegion::default(),
            frame_scheduler: FrameScheduler::new(),
            platform_accessibility_error: None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewOptions {
    pub background: Color,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            background: Color::WHITE,
        }
    }
}

struct LoadedDocument {
    source: String,
    base_url: BaseUrl,
    document_url: Option<WebUrl>,
    has_enforcing_csp_header: bool,
}

struct PendingNavigation {
    id: NavigationId,
    requested_url: WebUrl,
    fetch_request: FetchRequest,
    user_initiated: bool,
    visited: Vec<WebUrl>,
}

impl PendingNavigation {
    fn exchange_id(&self) -> NavigationExchangeId {
        NavigationExchangeId {
            navigation: self.id,
            hop: self.visited.len(),
        }
    }
}

pub struct View {
    id: ViewId,
    shared: Arc<EngineShared>,
    options: ViewOptions,
    loaded: Option<LoadedDocument>,
    document_origin: Option<Origin>,
    next_navigation_id: u64,
    pending_navigation: Option<PendingNavigation>,
    document_subresources: subresources::DocumentSubresources,
    form_text_input: Option<forms::FormTextInput>,
    activation_press: Option<activation::ActivationPress>,
    keyboard_focus: Option<focus::KeyboardFocus>,
    viewport: Option<Size>,
    session: Option<RenderSession>,
    scroll_tree: Option<ScrollTree>,
    pending_scroll_damage: DamageRegion,
    frame_scheduler: FrameScheduler,
    platform_accessibility_error: Option<super::PlatformAccessibilityBridgeError>,
}

impl View {
    pub fn id(&self) -> ViewId {
        self.id
    }

    pub fn base_url(&self) -> Option<&BaseUrl> {
        self.loaded.as_ref().map(|loaded| &loaded.base_url)
    }

    pub fn document_url(&self) -> Option<&WebUrl> {
        self.loaded
            .as_ref()
            .and_then(|loaded| loaded.document_url.as_ref())
    }

    pub fn pending_navigation(&self) -> Option<NavigationId> {
        self.pending_navigation.as_ref().map(|pending| pending.id)
    }

    pub const fn platform_accessibility_error(
        &self,
    ) -> Option<super::PlatformAccessibilityBridgeError> {
        self.platform_accessibility_error
    }

    pub fn request_frame(&mut self, cause: FrameCause) {
        self.frame_scheduler.request(cause);
    }

    pub const fn pending_frame_reasons(&self) -> FrameRequestReasons {
        self.frame_scheduler.pending_reasons()
    }

    pub const fn active_frame_request(&self) -> Option<FrameRequestId> {
        self.frame_scheduler.active_request()
    }

    pub fn begin_frame_request(&mut self) -> Result<Option<ScheduledFrameRequest>, EngineError> {
        Ok(self.frame_scheduler.begin()?)
    }

    pub fn complete_frame_request(&mut self, request: FrameRequestId) -> Result<(), EngineError> {
        self.frame_scheduler.complete(request)?;
        Ok(())
    }

    pub fn discard_frame_request(&mut self, request: FrameRequestId) -> Result<(), EngineError> {
        self.frame_scheduler.discard(request)?;
        Ok(())
    }

    pub fn root_scroll_node(&self) -> Option<ScrollNodeId> {
        self.scroll_tree.as_ref().map(ScrollTree::root)
    }

    pub fn root_scroll_offset(&self) -> Point {
        let Some(tree) = self.scroll_tree.as_ref() else {
            return Point::default();
        };
        tree.snapshot(tree.root())
            .map(|snapshot| snapshot.offset)
            .unwrap_or_default()
    }

    pub fn scroll_root_by(&mut self, delta: Point) -> Result<ScrollDelta, EngineError> {
        let changed = {
            let tree = self
                .scroll_tree
                .as_mut()
                .ok_or(EngineError::NoActiveRenderSession)?;
            tree.scroll_by(tree.root(), delta)?
        };
        self.apply_root_scroll_delta(changed)?;
        Ok(changed)
    }

    pub fn scroll_root_to(&mut self, offset: Point) -> Result<ScrollDelta, EngineError> {
        let changed = {
            let tree = self
                .scroll_tree
                .as_mut()
                .ok_or(EngineError::NoActiveRenderSession)?;
            tree.scroll_to(tree.root(), offset)?
        };
        self.apply_root_scroll_delta(changed)?;
        Ok(changed)
    }

    fn apply_root_scroll_delta(&mut self, delta: ScrollDelta) -> Result<(), EngineError> {
        if !delta.changed() {
            return Ok(());
        }
        self.cancel_pointer_activation();
        let session = self
            .session
            .as_mut()
            .ok_or(EngineError::NoActiveRenderSession)?;
        session.set_viewport_translation(Point {
            x: -delta.current.x,
            y: -delta.current.y,
        })?;
        if let Some(damage) = delta.damage {
            self.pending_scroll_damage.rects.push(damage);
        }
        self.frame_scheduler.request(FrameCause::Scroll);
        Ok(())
    }

    pub fn queue_image_decode(
        &mut self,
        encoded: Vec<u8>,
    ) -> Result<ImageDecodeReservation, EngineError> {
        let session = self
            .session
            .as_mut()
            .ok_or(EngineError::NoActiveRenderSession)?;
        Ok(session.queue_image_decode(encoded)?)
    }

    pub fn begin_image_decode(&mut self) -> Result<Option<ImageDecodeWork>, EngineError> {
        let session = self
            .session
            .as_mut()
            .ok_or(EngineError::NoActiveRenderSession)?;
        Ok(session.begin_image_decode()?)
    }

    pub fn complete_image_decode(
        &mut self,
        request: ImageDecodeRequestId,
        outcome: ImageDecodeOutcome,
    ) -> Result<ImageDecodeCompletion, EngineError> {
        let completion = {
            let session = self
                .session
                .as_mut()
                .ok_or(EngineError::NoActiveRenderSession)?;
            session.complete_image_decode(request, outcome)?
        };
        if completion.visual_change_pending {
            self.frame_scheduler.request(FrameCause::ResourceReady);
        }
        Ok(completion)
    }

    pub fn cancel_pending_image_decode(
        &mut self,
        request: ImageDecodeRequestId,
    ) -> Result<bool, EngineError> {
        let session = self
            .session
            .as_mut()
            .ok_or(EngineError::NoActiveRenderSession)?;
        Ok(session.cancel_pending_image_decode(request))
    }

    pub fn discard_active_image_decode(
        &mut self,
        request: ImageDecodeRequestId,
    ) -> Result<(), EngineError> {
        let session = self
            .session
            .as_mut()
            .ok_or(EngineError::NoActiveRenderSession)?;
        session.discard_active_image_decode(request)?;
        Ok(())
    }

    pub fn load_html(
        &mut self,
        source: impl Into<String>,
        base_url: impl Into<BaseUrl>,
    ) -> Result<(), EngineError> {
        let source = source.into();
        self.validate_document_source(&source)?;
        self.cancel_pending_navigation();
        self.install_document(LoadedDocument {
            source,
            base_url: base_url.into(),
            document_url: None,
            has_enforcing_csp_header: false,
        })?;
        self.document_origin = None;
        Ok(())
    }

    pub fn navigate(&self, request: NavigationRequest) -> RequestDisposition {
        if self.shared.host_policy.allow_navigation(self.id, &request) {
            self.shared
                .event_sink
                .on_event(&ViewEvent::NavigationRequested {
                    view: self.id,
                    request,
                });
            RequestDisposition::ForwardToEmbedder
        } else {
            self.shared
                .event_sink
                .on_event(&ViewEvent::NavigationBlocked {
                    view: self.id,
                    request,
                });
            RequestDisposition::Blocked
        }
    }

    /// Begin user-requested navigation through a named HTML link in the current rendered
    /// network document. An absent or unsupported link leaves pending navigation intact.
    pub fn begin_named_link_navigation(
        &mut self,
        element_id: &str,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        self.begin_user_navigation(self.named_link_target(element_id))
    }

    /// Activate the HTML link owning the topmost painted item at a viewport point.
    /// An absent or unsupported target leaves pending navigation intact.
    pub fn begin_painted_link_navigation(
        &mut self,
        point: Point,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        self.begin_user_navigation(self.painted_link_target(point))
    }

    fn begin_user_navigation(
        &mut self,
        target: Option<WebUrl>,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        target
            .map(|url| {
                self.begin_navigation(
                    NavigationRequest::new(url.as_str()).with_user_initiated(true),
                )
            })
            .transpose()
    }

    fn named_link_target(&self, element_id: &str) -> Option<WebUrl> {
        let document = self.session.as_ref()?.document();
        let (_, element) = html_elements(document).find(|(_, element)| {
            element.attributes.get("id").map(String::as_str) == Some(element_id)
        })?;
        self.link_target(document, element)
    }

    fn painted_activation_path(
        &self,
        point: Point,
    ) -> Option<impl Iterator<Item = (NodeId, &ElementData)> + Clone> {
        let session = self.painted_session()?;
        let document = session.document();
        let item = session.framebuffer().painted_item_at(
            session.display_list(),
            session.image_resources(),
            session.viewport_translation(),
            point,
        )?;
        let hit = item.fragment_in(&session.layout().fragments)?.dom_node?;
        let path = html_ancestor_path(document, hit);
        if path
            .clone()
            .any(|(_, element)| element.attributes.contains_key("inert"))
        {
            return None;
        }
        Some(path)
    }

    fn painted_session(&self) -> Option<&RenderSession> {
        let session = self.session.as_ref()?;
        (!self.document_subresources.presentation_pending
            && self.pending_scroll_damage.rects.is_empty()
            && session.dirty.through_generation() == session.document().generation()
            && session.pending_image_refreshes.is_empty())
        .then_some(session)
    }

    fn link_target(&self, document: &Document, element: &ElementData) -> Option<WebUrl> {
        let document_url = self.document_url()?;
        let origin = self.document_origin.as_ref()?;
        let attributes = &element.attributes;
        if element.tag_name.as_str() != "a" || attributes.contains_key("download") {
            return None;
        }
        if !targets_current_context(document, element) {
            return None;
        }
        let href = attributes.get("href")?;
        let url = document_base_url(document, document_url).join(href).ok()?;
        if !is_same_origin_http(&url, origin)
            || url.without_fragment() == document_url.without_fragment()
        {
            return None;
        }
        Some(url)
    }

    pub fn begin_navigation(
        &mut self,
        request: NavigationRequest,
    ) -> Result<NavigationStartOutcome, NavigationError> {
        if !self.shared.host_policy.allow_navigation(self.id, &request) {
            self.shared
                .event_sink
                .on_event(&ViewEvent::NavigationBlocked {
                    view: self.id,
                    request,
                });
            return Ok(NavigationStartOutcome::Blocked);
        }

        self.shared
            .event_sink
            .on_event(&ViewEvent::NavigationRequested {
                view: self.id,
                request: request.clone(),
            });

        let target = WebUrl::parse(request.url.as_str()).map_err(|error| {
            NavigationError::new(NavigationErrorKind::InvalidUrl, error.to_string())
        })?;
        if !matches!(target.scheme(), "http" | "https") {
            return Err(NavigationError::new(
                NavigationErrorKind::UnsupportedScheme,
                format!(
                    "document navigation scheme '{}' is not supported by the network contract",
                    target.scheme()
                ),
            ));
        }

        let origin = match &self.document_origin {
            Some(origin) => origin.clone(),
            None => {
                let origin = WebUrl::parse("about:blank")
                    .and_then(|url| url.origin())
                    .map_err(|error| {
                        NavigationError::new(
                            NavigationErrorKind::InvalidUrl,
                            format!("failed to establish initial document origin: {error}"),
                        )
                    })?;
                self.document_origin = Some(origin.clone());
                origin
            }
        };

        let mut limits = FetchLimits::default();
        limits.max_response_body_bytes = limits
            .max_response_body_bytes
            .min(self.shared.budget.max_document_source_bytes);
        let requested_url = target.clone();
        let fetch_request = document_fetch_request(target, origin, limits)?;

        let navigation = self.allocate_navigation_id()?;
        self.cancel_pointer_activation();
        self.cancel_keyboard_activation();
        let superseded = self
            .pending_navigation
            .replace(PendingNavigation {
                id: navigation,
                requested_url: requested_url.clone(),
                fetch_request: fetch_request.clone(),
                user_initiated: request.user_initiated,
                visited: Vec::new(),
            })
            .map(|pending| {
                self.shared
                    .event_sink
                    .on_event(&ViewEvent::NavigationSuperseded {
                        view: self.id,
                        navigation: pending.id,
                        url: pending.requested_url,
                    });
                pending.id
            });

        self.shared
            .event_sink
            .on_event(&ViewEvent::NavigationStarted {
                view: self.id,
                navigation,
                url: requested_url,
            });

        Ok(NavigationStartOutcome::Started(Box::new(NavigationStart {
            transport: NavigationTransportRequest {
                exchange: NavigationExchangeId { navigation, hop: 0 },
                request: fetch_request.network_request(),
            },
            superseded,
        })))
    }

    pub fn cancel_navigation(&mut self, navigation: NavigationId) -> NavigationCancelOutcome {
        if self.pending_navigation() != Some(navigation) {
            return NavigationCancelOutcome::Stale;
        }
        self.cancel_pending_navigation();
        NavigationCancelOutcome::Cancelled
    }

    pub fn cancel_pending_navigation(&mut self) -> Option<NavigationId> {
        let pending = self.pending_navigation.take()?;
        self.shared
            .event_sink
            .on_event(&ViewEvent::NavigationCancelled {
                view: self.id,
                navigation: pending.id,
                url: pending.requested_url,
            });
        Some(pending.id)
    }

    /// Complete a single exchange without following redirects.
    pub fn complete_navigation(
        &mut self,
        navigation: NavigationId,
        response: FetchResponse,
    ) -> NavigationCompletion {
        if self.active_exchange() != Some(NavigationExchangeId { navigation, hop: 0 }) {
            return NavigationCompletion::Stale;
        }
        self.finish_navigation(navigation, response, None)
    }

    fn finish_navigation(
        &mut self,
        navigation: NavigationId,
        response: FetchResponse,
        runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> NavigationCompletion {
        let pending = self
            .pending_navigation
            .take()
            .expect("matching navigation requires pending state");
        let target = pending.requested_url.clone();

        match self.prepare_navigation_document(&pending, &response) {
            Ok((source, final_url, origin)) => {
                let source_bytes = response.body().len();
                let status = response.status();
                let has_enforcing_csp_header = response
                    .headers()
                    .get_first("content-security-policy")
                    .is_some();
                if let Some(runtime) = runtime {
                    self.retire_script(runtime);
                }
                if let Err(error) = self.install_document(LoadedDocument {
                    source,
                    base_url: BaseUrl::new(final_url.as_str()),
                    document_url: Some(final_url.clone()),
                    has_enforcing_csp_header,
                }) {
                    return self.navigation_failed(
                        navigation,
                        target,
                        navigation_engine_error(error),
                    );
                }
                self.document_origin = Some(origin);
                if !has_enforcing_csp_header {
                    self.document_subresources.navigation = Some(navigation);
                }
                let commit = NavigationCommit {
                    navigation,
                    url: final_url,
                    status,
                    source_bytes,
                };
                self.shared
                    .event_sink
                    .on_event(&ViewEvent::NavigationCommitted {
                        view: self.id,
                        commit: commit.clone(),
                    });
                NavigationCompletion::Committed(commit)
            }
            Err(error) => self.navigation_failed(navigation, target, error),
        }
    }

    fn navigation_failed(
        &self,
        navigation: NavigationId,
        url: WebUrl,
        error: NavigationError,
    ) -> NavigationCompletion {
        self.shared
            .event_sink
            .on_event(&ViewEvent::NavigationFailed {
                view: self.id,
                navigation,
                url,
                error: error.clone(),
            });
        NavigationCompletion::Failed(error)
    }

    fn allocate_navigation_id(&mut self) -> Result<NavigationId, NavigationError> {
        let current = self.next_navigation_id;
        self.next_navigation_id = current.checked_add(1).ok_or_else(|| {
            NavigationError::new(
                NavigationErrorKind::NavigationIdentitySpaceExhausted,
                "view navigation identity space is exhausted",
            )
        })?;
        Ok(NavigationId(current))
    }

    fn prepare_navigation_document(
        &self,
        pending: &PendingNavigation,
        response: &FetchResponse,
    ) -> Result<(String, WebUrl, Origin), NavigationError> {
        validate_navigation_response_url(pending, response)?;
        let final_url = pending.requested_url.clone();

        match response.status() {
            100..=199 => {
                return Err(NavigationError::new(
                    NavigationErrorKind::InformationalResponse,
                    "informational HTTP response cannot complete document navigation",
                ));
            }
            204 | 205 => {
                return Err(NavigationError::new(
                    NavigationErrorKind::NoDocumentResponse,
                    "HTTP response does not create a replacement document",
                ));
            }
            300..=399 => {
                return Err(NavigationError::new(
                    NavigationErrorKind::RedirectUnsupported,
                    "HTTP redirect cannot complete the document without a supported follow-up",
                ));
            }
            _ => {}
        }

        let limit = self.shared.budget.max_document_source_bytes;
        if response.body().len() > limit {
            return Err(NavigationError::new(
                NavigationErrorKind::DocumentSourceLimitExceeded,
                format!(
                    "document response requires {} bytes; limit is {limit}",
                    response.body().len()
                ),
            ));
        }

        let source = document_encoding::html_source(response)?.to_owned();
        let origin = final_url.origin().map_err(|error| {
            NavigationError::new(
                NavigationErrorKind::InvalidUrl,
                format!("failed to derive committed document origin: {error}"),
            )
        })?;

        Ok((source, final_url, origin))
    }

    fn validate_document_source(&self, source: &str) -> Result<(), EngineError> {
        let limit = self.shared.budget.max_document_source_bytes;
        if source.len() > limit {
            return Err(EngineError::DocumentSourceLimitExceeded {
                bytes: source.len(),
                limit,
            });
        }
        Ok(())
    }

    fn install_document(&mut self, document: LoadedDocument) -> Result<(), EngineError> {
        self.validate_document_source(&document.source)?;

        self.shared.event_sink.on_event(&ViewEvent::DocumentLoaded {
            view: self.id,
            base_url: document.base_url.clone(),
            source_bytes: document.source.len(),
        });
        self.loaded = Some(document);
        self.viewport = None;
        self.document_subresources = subresources::DocumentSubresources::default();
        self.session = None;
        self.form_text_input = None;
        self.keyboard_focus = None;
        self.cancel_pointer_activation();
        self.scroll_tree = None;
        self.pending_scroll_damage = DamageRegion::default();
        self.frame_scheduler = FrameScheduler::new();
        self.frame_scheduler.request(FrameCause::Initial);
        self.platform_accessibility_error = self
            .shared
            .platform_host
            .accessibility_service()
            .and_then(|service| service.clear_snapshot().err())
            .map(super::PlatformAccessibilityBridgeError::Platform);
        Ok(())
    }

    pub fn request_resource(&self, request: ResourceRequest) -> RequestDisposition {
        if self
            .shared
            .host_policy
            .allow_resource_request(self.id, &request)
        {
            self.shared
                .event_sink
                .on_event(&ViewEvent::ResourceRequested {
                    view: self.id,
                    request,
                });
            RequestDisposition::ForwardToEmbedder
        } else {
            self.shared
                .event_sink
                .on_event(&ViewEvent::ResourceBlocked {
                    view: self.id,
                    request,
                });
            RequestDisposition::Blocked
        }
    }

    pub fn render(&mut self, viewport: Size) -> Result<ViewFrame<'_>, EngineError> {
        self.validate_viewport(viewport)?;
        if self.loaded.is_none() {
            return Err(EngineError::NoDocumentLoaded);
        }
        if self.viewport != Some(viewport) {
            self.cancel_pointer_activation();
        }

        let controls = ControlPresentation {
            form_text: self.form_text_paint(),
            focus: self.keyboard_focus.map(|focus| focus.node),
        };
        let status = match self.session.as_mut() {
            Some(session) if self.viewport != Some(viewport) => {
                session.resize_with_controls(viewport, controls)?;
                FrameStatus::ViewportRebuild
            }
            Some(session) => FrameStatus::Incremental(session.update_with_controls(controls)?),
            None => {
                let loaded = self.loaded.as_ref().ok_or(EngineError::NoDocumentLoaded)?;
                self.session = Some(RenderSession::new_with_limits(
                    &loaded.source,
                    RenderOptions {
                        viewport,
                        background: self.options.background,
                    },
                    RenderLimits {
                        max_document_source_bytes: self.shared.budget.max_document_source_bytes,
                        max_dom_nodes: self.shared.budget.max_dom_nodes,
                        max_dom_depth: self.shared.budget.max_dom_depth,
                        max_text_scalars: self.shared.budget.max_text_scalars,
                        max_css_rules: self.shared.budget.max_css_rules,
                        max_fragments: self.shared.budget.max_fragments,
                        max_display_commands: self.shared.budget.max_display_commands,
                    },
                )?);
                FrameStatus::Initial
            }
        };
        self.viewport = Some(viewport);

        let viewport_rect = Rect::new(0.0, 0.0, viewport.width, viewport.height);
        let content_size = self
            .session
            .as_ref()
            .expect("successful render establishes an active session")
            .layout()
            .fragments
            .scrollable_content_size();

        let geometry_delta = match self.scroll_tree.as_mut() {
            Some(tree) => {
                let root = tree.root();
                Some(tree.set_geometry(root, viewport_rect, content_size)?)
            }
            None => {
                self.scroll_tree = Some(ScrollTree::with_defaults(viewport_rect, content_size)?);
                None
            }
        };

        if let Some(delta) = geometry_delta {
            if delta.changed() {
                if let Some(damage) = delta.damage {
                    self.pending_scroll_damage.rects.push(damage);
                }
            }
        }

        if status == FrameStatus::Initial {
            let session = self
                .session
                .as_ref()
                .expect("initial render establishes a session");
            let position = self.document_url().and_then(|url| {
                fragment_navigation::initial_scroll_position(session, url, viewport.width)
            });
            if let Some(position) = position {
                let tree = self
                    .scroll_tree
                    .as_mut()
                    .expect("initial render establishes scrolling");
                if let Some(damage) = tree.scroll_to(tree.root(), position)?.damage {
                    self.pending_scroll_damage.rects.push(damage);
                }
            }
        }

        self.reveal_keyboard_focus(viewport)?;
        let scroll_offset = self.root_scroll_offset();
        let viewport_translation = Point {
            x: -scroll_offset.x,
            y: -scroll_offset.y,
        };
        self.session
            .as_mut()
            .expect("successful render establishes an active session")
            .set_viewport_translation(viewport_translation)?;

        self.platform_accessibility_error = match self.shared.platform_host.accessibility_service()
        {
            Some(service) => self
                .session
                .as_mut()
                .expect("successful render establishes an active session")
                .sync_platform_accessibility(service)
                .err(),
            None => None,
        };

        self.shared.event_sink.on_event(&ViewEvent::FrameRendered {
            view: self.id,
            viewport,
            status,
        });

        let mut damage = self
            .session
            .as_ref()
            .expect("successful render establishes an active session")
            .damage()
            .translated(viewport_translation);
        damage
            .rects
            .extend(std::mem::take(&mut self.pending_scroll_damage).rects);
        if std::mem::take(&mut self.document_subresources.presentation_pending) {
            damage.rects.push(viewport_rect);
        }

        let session = self
            .session
            .as_ref()
            .expect("successful render establishes an active session");
        let full_observability = match status {
            FrameStatus::Initial | FrameStatus::ViewportRebuild => Some(session.observability()),
            FrameStatus::Incremental(_) => None,
        };
        Ok(ViewFrame {
            framebuffer: session.framebuffer(),
            display_list: session.display_list(),
            image_resources: session.image_resources(),
            display_list_revision: session.display_list_revision(),
            damage,
            viewport_translation,
            clear_color: self.options.background,
            status,
            full_observability,
        })
    }

    fn validate_viewport(&self, viewport: Size) -> Result<(), EngineError> {
        let pixels = viewport_pixel_count(viewport)?;
        let limit = self.shared.budget.max_viewport_pixels;
        if pixels > limit {
            return Err(EngineError::ViewportPixelLimitExceeded { pixels, limit });
        }
        Ok(())
    }
}

fn document_base_url(document: &Document, document_url: &WebUrl) -> WebUrl {
    html_elements(document)
        .find_map(|(_, element)| {
            (element.tag_name.as_str() == "base")
                .then(|| element.attributes.get("href"))
                .flatten()
        })
        .and_then(|href| document_url.join(href).ok())
        .unwrap_or_else(|| document_url.clone())
}

fn is_same_origin_http(url: &WebUrl, origin: &Origin) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.origin().as_ref() == Ok(origin)
}

fn html_ancestor_path(
    document: &Document,
    node: NodeId,
) -> impl Iterator<Item = (NodeId, &ElementData)> + Clone {
    std::iter::successors(Some(node), |&id| document.node(id)?.parent).filter_map(|id| {
        match &document.node(id)?.kind {
            NodeKind::Element(element) if element.namespace == Namespace::Html => {
                Some((id, element))
            }
            _ => None,
        }
    })
}

fn has_meta_csp(document: &Document) -> bool {
    html_elements(document).any(|(_, element)| {
        element.tag_name.as_str() == "meta"
            && element
                .attributes
                .get("http-equiv")
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("content-security-policy"))
    })
}

fn targets_current_context(document: &Document, element: &ElementData) -> bool {
    element
        .attributes
        .get("target")
        .or_else(|| {
            html_elements(document).find_map(|(_, element)| {
                (element.tag_name.as_str() == "base")
                    .then(|| element.attributes.get("target"))
                    .flatten()
            })
        })
        .is_none_or(|target| target.is_empty() || target.eq_ignore_ascii_case("_self"))
}

fn html_elements(document: &Document) -> impl Iterator<Item = (NodeId, &ElementData)> {
    html_elements_from(document, document.root(), |tag| {
        matches!(tag, "template" | "picture" | "noscript")
    })
}

fn html_elements_from(
    document: &Document,
    root: NodeId,
    skip: impl Fn(&str) -> bool,
) -> impl Iterator<Item = (NodeId, &ElementData)> {
    let mut stack = vec![root];
    std::iter::from_fn(move || {
        while let Some(id) = stack.pop() {
            let node = document.node(id)?;
            if let NodeKind::Element(element) = &node.kind {
                if element.namespace == Namespace::Html {
                    if !skip(element.tag_name.as_str()) {
                        stack.extend(node.children.iter().rev().copied());
                        return Some((id, element));
                    }
                    continue;
                }
            }
            stack.extend(node.children.iter().rev().copied());
        }
        None
    })
}

pub struct ViewFrame<'a> {
    pub framebuffer: &'a Framebuffer,
    pub display_list: &'a DisplayList,
    pub image_resources: &'a ImageResourceStore,
    pub display_list_revision: DisplayListRevision,
    pub damage: DamageRegion,
    pub viewport_translation: Point,
    pub clear_color: Color,
    pub status: FrameStatus,
    pub full_observability: Option<RenderObservability>,
}

impl ViewFrame<'_> {
    pub fn compositor_cause(&self) -> FrameCause {
        match self.status {
            FrameStatus::Initial => FrameCause::Initial,
            FrameStatus::ViewportRebuild => FrameCause::Resize,
            FrameStatus::Incremental(_) => FrameCause::SceneChange,
        }
    }

    pub fn plan_compositor_frame(
        &self,
        planner: &mut FramePlanner,
        surface_size: SurfaceSize,
    ) -> Result<FrameDecision, FramePlannerError> {
        self.plan_compositor_frame_with_cause(planner, surface_size, self.compositor_cause())
    }

    pub fn plan_compositor_frame_with_cause(
        &self,
        planner: &mut FramePlanner,
        surface_size: SurfaceSize,
        cause: FrameCause,
    ) -> Result<FrameDecision, FramePlannerError> {
        planner.plan(
            surface_size,
            self.display_list_revision,
            &self.damage,
            cause,
        )
    }
}

fn navigation_engine_error(error: EngineError) -> NavigationError {
    match error {
        EngineError::DocumentSourceLimitExceeded { bytes, limit } => NavigationError::new(
            NavigationErrorKind::DocumentSourceLimitExceeded,
            format!("document source requires {bytes} bytes; limit is {limit}"),
        ),
        other => NavigationError::new(
            NavigationErrorKind::FetchPolicy,
            format!("navigation document commit failed: {other}"),
        ),
    }
}

fn viewport_pixel_count(size: Size) -> Result<u64, RenderError> {
    validate_viewport_size(size)?;
    if !size.width.is_finite() || !size.height.is_finite() {
        return Err(RenderError::Framebuffer(FramebufferError::NonFiniteSize));
    }

    let width = size.width.max(1.0).round();
    let height = size.height.max(1.0).round();
    if width > u32::MAX as f32 || height > u32::MAX as f32 {
        return Err(RenderError::Framebuffer(
            FramebufferError::DimensionsTooLarge,
        ));
    }

    u64::from(width as u32)
        .checked_mul(u64::from(height as u32))
        .ok_or(RenderError::Framebuffer(
            FramebufferError::PixelCountOverflow,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IncrementalMode;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct RecordingEvents(Arc<Mutex<Vec<ViewEvent>>>);

    impl RecordingEvents {
        fn snapshot(&self) -> Vec<ViewEvent> {
            self.0.lock().expect("event recorder lock").clone()
        }
    }

    impl EventSink for RecordingEvents {
        fn on_event(&self, event: &ViewEvent) {
            self.0
                .lock()
                .expect("event recorder lock")
                .push(event.clone());
        }
    }

    struct BlockNavigation;

    impl HostPolicy for BlockNavigation {
        fn allow_navigation(&self, _view: ViewId, _request: &NavigationRequest) -> bool {
            false
        }
    }

    struct TestPlatformHost;

    impl PlatformHost for TestPlatformHost {
        fn name(&self) -> &'static str {
            "test-platform"
        }

        fn capabilities(&self) -> PlatformCapabilities {
            PlatformCapabilities {
                window_events: true,
                ..PlatformCapabilities::NONE
            }
        }
    }

    #[test]
    fn engine_exposes_platform_host_without_platform_specific_types() {
        let engine = Engine::builder()
            .platform_host(TestPlatformHost)
            .build()
            .unwrap();

        assert_eq!(engine.platform_name(), "test-platform");
        assert!(
            engine
                .platform_capabilities()
                .supports(rarog_platform::PlatformService::WindowEvents)
        );
        assert!(
            !engine
                .platform_capabilities()
                .supports(rarog_platform::PlatformService::GpuCompositor)
        );
    }

    #[test]
    fn loading_a_document_schedules_an_initial_frame() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        assert!(view.pending_frame_reasons().is_empty());

        view.load_html("<div>Rarog</div>", BaseUrl::about_blank())
            .unwrap();
        assert!(view.pending_frame_reasons().contains(FrameCause::Initial));

        let request = view.begin_frame_request().unwrap().unwrap();
        assert_eq!(request.primary_cause(), FrameCause::Initial);
        assert_eq!(view.active_frame_request(), Some(request.id()));
        view.complete_frame_request(request.id()).unwrap();
        assert_eq!(view.active_frame_request(), None);
        assert!(view.begin_frame_request().unwrap().is_none());
    }

    #[test]
    fn view_frame_requests_coalesce_and_preserve_work_queued_during_a_frame() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>Rarog</div>", BaseUrl::about_blank())
            .unwrap();

        let initial = view.begin_frame_request().unwrap().unwrap();
        view.request_frame(FrameCause::SceneChange);
        view.request_frame(FrameCause::ResourceReady);
        view.request_frame(FrameCause::SceneChange);
        assert!(
            view.pending_frame_reasons()
                .contains(FrameCause::SceneChange)
        );
        assert!(
            view.pending_frame_reasons()
                .contains(FrameCause::ResourceReady)
        );

        view.complete_frame_request(initial.id()).unwrap();
        let follow_up = view.begin_frame_request().unwrap().unwrap();
        assert_eq!(follow_up.primary_cause(), FrameCause::ResourceReady);
        assert!(follow_up.reasons().contains(FrameCause::SceneChange));
        view.discard_frame_request(follow_up.id()).unwrap();
    }

    #[test]
    fn image_decode_requires_an_active_render_session() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();

        assert_eq!(
            view.queue_image_decode(vec![1]).unwrap_err(),
            EngineError::NoActiveRenderSession
        );
    }

    #[test]
    fn referenced_image_completion_schedules_resource_ready_frame() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>Rarog</div>", BaseUrl::about_blank())
            .unwrap();
        let initial_request = view.begin_frame_request().unwrap().unwrap();
        view.complete_frame_request(initial_request.id()).unwrap();
        let viewport = Size {
            width: 160.0,
            height: 90.0,
        };
        view.render(viewport).unwrap();

        let reservation = view.queue_image_decode(vec![1, 2, 3]).unwrap();
        let pending = view
            .session
            .as_ref()
            .unwrap()
            .image_resources()
            .revision_ref(reservation.resource())
            .unwrap();
        view.session.as_mut().unwrap().display_list = DisplayList::try_from_parts(
            vec![rarog_paint::DisplayItemId {
                source: 77,
                fragment: 1,
                slot: 0,
            }],
            vec![rarog_paint::DisplayCommand::DrawImage {
                rect: rarog_types::Rect::new(0.0, 0.0, 2.0, 2.0),
                image: pending,
            }],
        )
        .unwrap();

        let work = view.begin_image_decode().unwrap().unwrap();
        let completion = view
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

        assert!(completion.visual_change_pending);
        assert!(
            view.pending_frame_reasons()
                .contains(FrameCause::ResourceReady)
        );

        let request = view.begin_frame_request().unwrap().unwrap();
        assert_eq!(request.primary_cause(), FrameCause::ResourceReady);
        let frame = view.render(viewport).unwrap();
        assert!(matches!(
            frame.status,
            FrameStatus::Incremental(IncrementalReport {
                mode: IncrementalMode::PaintOnlyReuse,
                ..
            })
        ));
        assert_eq!(
            frame.damage.rects,
            vec![rarog_types::Rect::new(0.0, 0.0, 2.0, 2.0)]
        );
        view.complete_frame_request(request.id()).unwrap();
    }

    #[test]
    fn root_scroll_schedules_scroll_frame_without_changing_scene_revision() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html(
            "<div style=\"height:40px;background:#ff0000\"></div><div style=\"height:100px;background:#0000ff\"></div>",
            BaseUrl::about_blank(),
        )
        .unwrap();
        let viewport = Size {
            width: 100.0,
            height: 80.0,
        };

        let initial_request = view.begin_frame_request().unwrap().unwrap();
        let (initial_revision, initial_hash) = {
            let frame = view.render(viewport).unwrap();
            assert_eq!(frame.viewport_translation, Point::default());
            let initial_hash = frame.framebuffer.stable_hash64();
            (frame.display_list_revision, initial_hash)
        };
        view.complete_frame_request(initial_request.id()).unwrap();

        let root = view
            .root_scroll_node()
            .expect("render creates a root scroll node");
        assert!(
            view.scroll_tree
                .as_ref()
                .unwrap()
                .snapshot(root)
                .unwrap()
                .content_size
                .height
                > viewport.height
        );

        let delta = view.scroll_root_by(Point { x: 0.0, y: 50.0 }).unwrap();
        assert!(delta.changed());
        assert_eq!(delta.current, Point { x: 0.0, y: 50.0 });
        assert!(view.pending_frame_reasons().contains(FrameCause::Scroll));

        let request = view.begin_frame_request().unwrap().unwrap();
        assert_eq!(request.primary_cause(), FrameCause::Scroll);
        let frame = view.render(viewport).unwrap();
        assert_eq!(frame.display_list_revision, initial_revision);
        assert_eq!(frame.viewport_translation, Point { x: 0.0, y: -50.0 });
        assert_eq!(frame.damage.rects, vec![Rect::new(0.0, 0.0, 100.0, 80.0)]);
        assert_ne!(frame.framebuffer.stable_hash64(), initial_hash);
        view.complete_frame_request(request.id()).unwrap();
    }

    #[test]
    fn scene_damage_is_projected_through_current_root_scroll_offset() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html(
            "<div id=\"hero\" style=\"height:60px;background:#ff0000\"></div><div style=\"height:120px\"></div>",
            BaseUrl::about_blank(),
        )
        .unwrap();
        let viewport = Size {
            width: 100.0,
            height: 80.0,
        };

        let initial = view.begin_frame_request().unwrap().unwrap();
        view.render(viewport).unwrap();
        view.complete_frame_request(initial.id()).unwrap();

        view.scroll_root_by(Point { x: 0.0, y: 20.0 }).unwrap();
        let scroll = view.begin_frame_request().unwrap().unwrap();
        view.render(viewport).unwrap();
        view.complete_frame_request(scroll.id()).unwrap();

        let hero = {
            let document = view.session.as_ref().unwrap().document();
            let mut stack = vec![document.root()];
            let mut found = None;
            while let Some(node) = stack.pop() {
                if document.node(node).and_then(|current| match &current.kind {
                    rarog_dom::NodeKind::Element(element) => {
                        element.attributes.get("id").map(String::as_str)
                    }
                    _ => None,
                }) == Some("hero")
                {
                    found = Some(node);
                    break;
                }
                if let Some(children) = document.children(node) {
                    stack.extend(children.iter().rev().copied());
                }
            }
            found.expect("test document contains #hero")
        };
        view.session
            .as_mut()
            .unwrap()
            .document_mut()
            .set_attribute(hero, "style", "height:60px;background:#0000ff")
            .unwrap();
        view.request_frame(FrameCause::SceneChange);
        let request = view.begin_frame_request().unwrap().unwrap();
        let (frame_damage, translation) = {
            let frame = view.render(viewport).unwrap();
            (frame.damage.clone(), frame.viewport_translation)
        };
        view.complete_frame_request(request.id()).unwrap();

        let document_damage = view.session.as_ref().unwrap().damage().clone();
        assert!(!document_damage.rects.is_empty());
        assert_eq!(frame_damage, document_damage.translated(translation));
        assert_eq!(translation, Point { x: 0.0, y: -20.0 });
    }

    #[test]
    fn clamped_root_scroll_does_not_schedule_redundant_frame() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div style=\"height:120px\"></div>", BaseUrl::about_blank())
            .unwrap();
        let viewport = Size {
            width: 100.0,
            height: 80.0,
        };

        let initial = view.begin_frame_request().unwrap().unwrap();
        view.render(viewport).unwrap();
        view.complete_frame_request(initial.id()).unwrap();

        let root = view.root_scroll_node().unwrap();
        let snapshot = view.scroll_tree.as_ref().unwrap().snapshot(root).unwrap();
        let max_y = (snapshot.content_size.height - snapshot.viewport.size.height).max(0.0);
        let first = view.scroll_root_to(Point { x: 0.0, y: 1000.0 }).unwrap();
        assert_eq!(first.current, Point { x: 0.0, y: max_y });
        let scroll = view.begin_frame_request().unwrap().unwrap();
        view.render(viewport).unwrap();
        view.complete_frame_request(scroll.id()).unwrap();

        let clamped = view.scroll_root_by(Point { x: 0.0, y: 10.0 }).unwrap();
        assert!(!clamped.changed());
        assert!(view.pending_frame_reasons().is_empty());
        assert!(view.begin_frame_request().unwrap().is_none());
    }

    #[test]
    fn engine_view_loads_renders_and_reuses_session() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>Rarog</div>", BaseUrl::about_blank())
            .unwrap();
        let viewport = Size {
            width: 160.0,
            height: 90.0,
        };

        {
            let frame = view.render(viewport).unwrap();
            assert_eq!(frame.status, FrameStatus::Initial);
            assert!(!frame.display_list.is_empty());
            let observability = frame
                .full_observability
                .expect("initial frame exposes full render observability");
            assert_eq!(
                observability.counters.display_commands,
                frame.display_list.len()
            );
        }

        let frame = view.render(viewport).unwrap();
        assert!(matches!(
            frame.status,
            FrameStatus::Incremental(IncrementalReport {
                mode: IncrementalMode::Unchanged,
                ..
            })
        ));
        assert_eq!(frame.full_observability, None);
    }

    #[test]
    fn view_frame_exposes_its_render_session_image_store() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>Rarog</div>", BaseUrl::about_blank())
            .unwrap();

        let frame = view
            .render(Size {
                width: 160.0,
                height: 90.0,
            })
            .unwrap();

        assert!(frame.image_resources.is_empty());
    }

    #[test]
    fn view_frames_drive_compositor_planning_from_retained_revisions() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>Rarog</div>", BaseUrl::about_blank())
            .unwrap();
        let viewport = Size {
            width: 160.0,
            height: 90.0,
        };
        let surface = rarog_compositor::SurfaceId::new(9).unwrap();
        let surface_size = SurfaceSize::new(160, 90);
        let mut planner = FramePlanner::new(surface);

        let initial_revision = {
            let initial = view.render(viewport).unwrap();
            assert_eq!(initial.display_list_revision, DisplayListRevision::new(1));
            let FrameDecision::Submit(initial_plan) = initial
                .plan_compositor_frame(&mut planner, surface_size)
                .unwrap()
            else {
                panic!("initial view frame must submit");
            };
            assert_eq!(initial_plan.cause(), FrameCause::Initial);
            assert_eq!(
                initial_plan.update_kind(),
                rarog_compositor::FrameUpdateKind::Full
            );
            planner.complete(initial_plan.id()).unwrap();
            initial.display_list_revision
        };

        {
            let unchanged = view.render(viewport).unwrap();
            assert_eq!(unchanged.display_list_revision, initial_revision);
            assert_eq!(
                unchanged
                    .plan_compositor_frame(&mut planner, surface_size)
                    .unwrap(),
                FrameDecision::Noop
            );
        }

        let resized = view
            .render(Size {
                width: 220.0,
                height: 120.0,
            })
            .unwrap();
        let FrameDecision::Submit(resize_plan) = resized
            .plan_compositor_frame(&mut planner, SurfaceSize::new(220, 120))
            .unwrap()
        else {
            panic!("resized view frame must submit");
        };
        assert_eq!(resize_plan.cause(), FrameCause::Resize);
        assert_eq!(
            resize_plan.update_kind(),
            rarog_compositor::FrameUpdateKind::Full
        );
    }

    #[test]
    fn viewport_change_reuses_session_and_reports_rebuild_observability() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>Rarog</div>", BaseUrl::about_blank())
            .unwrap();

        view.render(Size {
            width: 160.0,
            height: 90.0,
        })
        .unwrap();
        let frame = view
            .render(Size {
                width: 220.0,
                height: 120.0,
            })
            .unwrap();

        assert_eq!(frame.status, FrameStatus::ViewportRebuild);
        assert_eq!(frame.framebuffer.width, 220);
        assert_eq!(frame.framebuffer.height, 120);
        assert_eq!(
            frame
                .full_observability
                .expect("viewport rebuild exposes observability")
                .timings
                .parse,
            std::time::Duration::ZERO
        );
    }

    #[test]
    fn load_html_enforces_source_budget_before_parsing() {
        let engine = Engine::builder()
            .resource_budget(ResourceBudget {
                max_document_source_bytes: 4,
                max_viewport_pixels: 100,
                ..ResourceBudget::default()
            })
            .build()
            .unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();

        assert_eq!(
            view.load_html("12345", BaseUrl::about_blank()),
            Err(EngineError::DocumentSourceLimitExceeded { bytes: 5, limit: 4 })
        );
    }

    #[test]
    fn viewport_budget_is_checked_before_framebuffer_allocation() {
        let engine = Engine::builder()
            .resource_budget(ResourceBudget {
                max_document_source_bytes: 1024,
                max_viewport_pixels: 100,
                ..ResourceBudget::default()
            })
            .build()
            .unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>x</div>", BaseUrl::about_blank())
            .unwrap();

        assert!(matches!(
            view.render(Size {
                width: 11.0,
                height: 10.0,
            }),
            Err(EngineError::ViewportPixelLimitExceeded {
                pixels: 110,
                limit: 100
            })
        ));
    }

    #[test]
    fn negative_viewport_is_rejected_before_rendering() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<div>x</div>", BaseUrl::about_blank())
            .unwrap();

        assert!(matches!(
            view.render(Size {
                width: -1.0,
                height: 10.0,
            }),
            Err(EngineError::Render(RenderError::InvalidViewportSize))
        ));
    }

    #[test]
    fn navigation_policy_blocks_without_networking() {
        let events = RecordingEvents::default();
        let engine = Engine::builder()
            .host_policy(BlockNavigation)
            .event_sink(events.clone())
            .build()
            .unwrap();
        let view = engine.create_view(ViewOptions::default()).unwrap();
        let request = NavigationRequest::new("https://example.test/").with_user_initiated(true);

        assert_eq!(view.navigate(request.clone()), RequestDisposition::Blocked);
        assert!(events.snapshot().contains(&ViewEvent::NavigationBlocked {
            view: view.id(),
            request,
        }));
    }

    fn html_navigation_response(url: &str, body: &str) -> FetchResponse {
        navigation_response(url, &["text/html; charset=utf-8"], body.as_bytes())
    }

    fn navigation_response(url: &str, content_types: &[&str], body: &[u8]) -> FetchResponse {
        let mut headers = rarog_fetch::HeaderList::default();
        for &value in content_types {
            headers.append("Content-Type", value).unwrap();
        }
        FetchResponse::try_new(
            Some(WebUrl::parse(url).unwrap()),
            200,
            headers,
            body.to_vec(),
            1024 * 1024,
        )
        .unwrap()
    }

    fn deliver_document(
        view: &mut View,
        url: &str,
        response: FetchResponse,
    ) -> NavigationCompletion {
        let NavigationStartOutcome::Started(start) =
            view.begin_navigation(NavigationRequest::new(url)).unwrap()
        else {
            panic!("expected a network request");
        };
        view.complete_navigation(start.transport().navigation(), response)
    }

    #[test]
    fn network_html_encoding_renders_utf8_from_meta_bom_or_transport() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let options = RenderOptions {
            viewport: Size {
                width: 144.0,
                height: 48.0,
            },
            background: Color::WHITE,
        };
        let expected = crate::render_html("<!doctype html><p>Привет</p>", options)
            .unwrap()
            .framebuffer
            .to_rgba8();
        let url = "https://example.test/guide";
        for (content_type, prefix) in [
            ("text/html", "<!doctype html><meta charset=UTF8>"),
            (
                "text/html",
                "<!doctype html><meta content='text/html; charset=unicode-1-1-utf-8' http-equiv=Content-Type>",
            ),
            ("text/html; charset=windows-1252", "\u{feff}<!doctype html>"),
            (
                "TEXT/HTML; note=\"a;b\"; charset=\"UTF-8\"",
                "<!doctype html><meta charset=windows-1252>",
            ),
        ] {
            let source = format!("{prefix}<p>Привет</p>");
            let result = deliver_document(
                &mut view,
                url,
                navigation_response(url, &[content_type], source.as_bytes()),
            );
            assert!(
                matches!(result, NavigationCompletion::Committed(_)),
                "{result:?}"
            );
            assert_eq!(
                view.render(options.viewport)
                    .unwrap()
                    .framebuffer
                    .to_rgba8(),
                expected
            );
        }
    }

    #[test]
    fn network_html_encoding_failure_preserves_the_committed_document() {
        use NavigationErrorKind as Kind;
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let original = "https://example.test/original";
        assert!(matches!(
            deliver_document(
                &mut view,
                original,
                html_navigation_response(original, "<p>Existing</p>")
            ),
            NavigationCompletion::Committed(_)
        ));
        let viewport = Size {
            width: 144.0,
            height: 48.0,
        };
        let expected = view.render(viewport).unwrap().framebuffer.stable_hash64();
        let url = "https://example.test/replacement";
        for (content_types, body, kind) in [
            (
                &["text/html", "text/html; charset=utf-8"][..],
                &b"<meta charset=utf-8>"[..],
                Kind::UnsupportedContentType,
            ),
            (
                &["text/html; charset=utf-8; charset=windows-1252"],
                b"<meta charset=utf-8>",
                Kind::UnsupportedEncoding,
            ),
            (
                &["text/html; note=\"a; charset=utf-8\""],
                b"<!-- <meta charset=utf-8> -->",
                Kind::UnsupportedEncoding,
            ),
            (
                &["text/html"],
                b"<meta charset=utf-8><p>\xff</p>",
                Kind::InvalidDocumentEncoding,
            ),
        ] {
            let response = navigation_response(url, content_types, body);
            let NavigationCompletion::Failed(error) = deliver_document(&mut view, url, response)
            else {
                panic!("expected encoding rejection for {content_types:?}");
            };
            assert_eq!(error.kind(), kind);
            assert_eq!(view.document_url().map(WebUrl::as_str), Some(original));
            assert_eq!(view.pending_navigation(), None);
            assert_eq!(
                view.render(viewport).unwrap().framebuffer.stable_hash64(),
                expected
            );
        }
    }

    #[test]
    fn network_fragment_positions_the_first_frame_without_reapplying_after_user_scroll() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let url = "https://example.test/guide#раздел";
        let NavigationStartOutcome::Started(start) =
            view.begin_navigation(NavigationRequest::new(url)).unwrap()
        else {
            panic!("expected a network request");
        };
        assert_eq!(
            start.transport().request().url().as_str(),
            "https://example.test/guide"
        );
        let source = "<div style='height:128px;background:#aa0000'></div><div id='раздел' style='height:36px;background:#2468ac'>Раздел</div><div style='height:150px'></div>";
        let NavigationCompletion::Committed(commit) = view.complete_navigation(
            start.transport().navigation(),
            html_navigation_response("https://example.test/guide", source),
        ) else {
            panic!("expected a committed document");
        };
        assert_eq!(commit.url(), &WebUrl::parse(url).unwrap());

        let viewport = Size {
            width: 96.0,
            height: 64.0,
        };
        let frame = view.render(viewport).unwrap();
        assert_eq!(frame.status, FrameStatus::Initial);
        assert_eq!(frame.viewport_translation, Point { x: 0.0, y: -136.0 });
        assert_eq!(
            &frame.framebuffer.to_rgba8()[40..44],
            &[0x24, 0x68, 0xac, 255]
        );

        view.scroll_root_to(Point::default()).unwrap();
        let frame = view
            .render(Size {
                width: 88.0,
                ..viewport
            })
            .unwrap();
        assert_eq!(frame.status, FrameStatus::ViewportRebuild);
        assert_eq!(frame.viewport_translation, Point::default());
        assert_eq!(view.document_url(), Some(commit.url()));
    }

    #[test]
    fn navigation_transaction_supersession_rejects_stale_completion() {
        let events = RecordingEvents::default();
        let engine = Engine::builder()
            .event_sink(events.clone())
            .build()
            .unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();

        let first = match view
            .begin_navigation(NavigationRequest::new("https://a.example.test/"))
            .unwrap()
        {
            NavigationStartOutcome::Started(start) => start,
            NavigationStartOutcome::Blocked => panic!("navigation unexpectedly blocked"),
        };
        let first_id = first.transport().navigation();
        assert_eq!(first_id.get(), 1);
        assert_eq!(first.superseded(), None);

        let second = match view
            .begin_navigation(NavigationRequest::new(
                "https://b.example.test/path#fragment",
            ))
            .unwrap()
        {
            NavigationStartOutcome::Started(start) => start,
            NavigationStartOutcome::Blocked => panic!("navigation unexpectedly blocked"),
        };
        let second_id = second.transport().navigation();
        assert_eq!(second_id.get(), 2);
        assert_eq!(second.superseded(), Some(first_id));
        assert_eq!(
            second.transport().request().url().as_str(),
            "https://b.example.test/path"
        );
        assert_eq!(view.pending_navigation(), Some(second_id));

        assert_eq!(
            view.complete_navigation(
                first_id,
                html_navigation_response("https://a.example.test/", "<p>stale</p>")
            ),
            NavigationCompletion::Stale
        );
        assert_eq!(view.pending_navigation(), Some(second_id));
        assert!(view.document_url().is_none());

        let completion = view.complete_navigation(
            second_id,
            html_navigation_response(
                "https://b.example.test/path",
                "<!doctype html><p>current</p>",
            ),
        );
        let NavigationCompletion::Committed(commit) = completion else {
            panic!("current navigation did not commit");
        };
        assert_eq!(commit.navigation(), second_id);
        assert_eq!(
            commit.url().as_str(),
            "https://b.example.test/path#fragment"
        );
        assert_eq!(commit.status(), 200);
        assert_eq!(view.document_url(), Some(commit.url()));
        assert_eq!(
            view.base_url().map(BaseUrl::as_str),
            Some("https://b.example.test/path#fragment")
        );
        assert_eq!(view.pending_navigation(), None);

        let snapshot = events.snapshot();
        assert!(snapshot.iter().any(|event| matches!(
            event,
            ViewEvent::NavigationSuperseded {
                navigation,
                ..
            } if *navigation == first_id
        )));
        assert!(snapshot.iter().any(|event| matches!(
            event,
            ViewEvent::NavigationCommitted {
                commit: event_commit,
                ..
            } if event_commit.navigation() == second_id
        )));
    }

    #[test]
    fn cancelled_navigation_cannot_commit_and_ids_are_not_reused() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();

        let first = match view
            .begin_navigation(NavigationRequest::new("https://example.test/one"))
            .unwrap()
        {
            NavigationStartOutcome::Started(start) => start,
            NavigationStartOutcome::Blocked => panic!("navigation unexpectedly blocked"),
        };
        let first_id = first.transport().navigation();
        assert_eq!(
            view.cancel_navigation(first_id),
            NavigationCancelOutcome::Cancelled
        );
        assert_eq!(
            view.complete_navigation(
                first_id,
                html_navigation_response("https://example.test/one", "<p>late</p>")
            ),
            NavigationCompletion::Stale
        );

        let second = match view
            .begin_navigation(NavigationRequest::new("https://example.test/two"))
            .unwrap()
        {
            NavigationStartOutcome::Started(start) => start,
            NavigationStartOutcome::Blocked => panic!("navigation unexpectedly blocked"),
        };
        assert!(second.transport().navigation().get() > first_id.get());
        assert_eq!(second.superseded(), None);
    }

    #[test]
    fn navigation_response_policy_fails_closed_without_replacing_document() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        view.load_html("<p>existing</p>", BaseUrl::about_blank())
            .unwrap();

        let start = match view
            .begin_navigation(NavigationRequest::new("https://example.test/next"))
            .unwrap()
        {
            NavigationStartOutcome::Started(start) => start,
            NavigationStartOutcome::Blocked => panic!("navigation unexpectedly blocked"),
        };
        let navigation = start.transport().navigation();
        let mut headers = rarog_fetch::HeaderList::default();
        headers.append("Content-Type", "text/html").unwrap();
        let response = FetchResponse::try_new(
            Some(WebUrl::parse("https://example.test/next").unwrap()),
            200,
            headers,
            vec![0xE9],
            1024,
        )
        .unwrap();

        let NavigationCompletion::Failed(error) = view.complete_navigation(navigation, response)
        else {
            panic!("unsupported encoding unexpectedly committed");
        };
        assert_eq!(error.kind(), NavigationErrorKind::UnsupportedEncoding);
        assert_eq!(view.base_url(), Some(&BaseUrl::about_blank()));
        assert!(view.document_url().is_none());
        assert_eq!(view.pending_navigation(), None);
    }

    #[test]
    fn document_response_without_transport_url_fails_closed() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let start = match view
            .begin_navigation(NavigationRequest::new("https://example.test/start"))
            .unwrap()
        {
            NavigationStartOutcome::Started(start) => start,
            NavigationStartOutcome::Blocked => panic!("navigation unexpectedly blocked"),
        };
        let navigation = start.transport().navigation();
        let mut headers = rarog_fetch::HeaderList::default();
        headers
            .append("Content-Type", "text/html; charset=utf-8")
            .unwrap();
        let response =
            FetchResponse::try_new(None, 200, headers, b"<p>x</p>".to_vec(), 1024).unwrap();

        let NavigationCompletion::Failed(error) = view.complete_navigation(navigation, response)
        else {
            panic!("response without URL unexpectedly committed");
        };
        assert_eq!(error.kind(), NavigationErrorKind::MissingResponseUrl);
        assert!(view.document_url().is_none());
    }

    #[test]
    fn backend_cannot_hide_redirect_by_changing_final_response_url() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let start = match view
            .begin_navigation(NavigationRequest::new("https://example.test/start"))
            .unwrap()
        {
            NavigationStartOutcome::Started(start) => start,
            NavigationStartOutcome::Blocked => panic!("navigation unexpectedly blocked"),
        };
        let navigation = start.transport().navigation();

        let NavigationCompletion::Failed(error) = view.complete_navigation(
            navigation,
            html_navigation_response("https://example.test/final", "<p>redirected</p>"),
        ) else {
            panic!("backend-controlled final URL unexpectedly committed");
        };
        assert_eq!(error.kind(), NavigationErrorKind::UnexpectedResponseUrl);
        assert!(view.document_url().is_none());
    }

    #[test]
    fn navigation_policy_blocks_transaction_before_transport_projection() {
        let events = RecordingEvents::default();
        let engine = Engine::builder()
            .host_policy(BlockNavigation)
            .event_sink(events.clone())
            .build()
            .unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let request = NavigationRequest::new("https://example.test/");

        assert_eq!(
            view.begin_navigation(request.clone()).unwrap(),
            NavigationStartOutcome::Blocked
        );
        assert_eq!(view.pending_navigation(), None);
        assert!(events.snapshot().contains(&ViewEvent::NavigationBlocked {
            view: view.id(),
            request,
        }));
    }

    #[test]
    fn resource_requests_are_forwarded_to_embedder() {
        let events = RecordingEvents::default();
        let engine = Engine::builder()
            .event_sink(events.clone())
            .build()
            .unwrap();
        let view = engine.create_view(ViewOptions::default()).unwrap();
        let request =
            ResourceRequest::new("https://example.test/app.css", RequestDestination::Style);

        assert_eq!(
            view.request_resource(request.clone()),
            RequestDisposition::ForwardToEmbedder
        );
        assert!(events.snapshot().contains(&ViewEvent::ResourceRequested {
            view: view.id(),
            request,
        }));
    }

    #[test]
    fn rendering_requires_a_loaded_document() {
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();

        assert!(matches!(
            view.render(Size {
                width: 20.0,
                height: 20.0,
            }),
            Err(EngineError::NoDocumentLoaded)
        ));
    }

    #[test]
    fn builder_rejects_budget_above_framebuffer_safety_limit() {
        assert!(matches!(
            Engine::builder()
                .resource_budget(ResourceBudget {
                    max_document_source_bytes: 1,
                    max_viewport_pixels: MAX_FRAMEBUFFER_PIXELS + 1,
                    ..ResourceBudget::default()
                })
                .build(),
            Err(EngineError::InvalidResourceBudget)
        ));
    }
}
