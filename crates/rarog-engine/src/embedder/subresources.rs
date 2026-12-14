use super::{
    BaseUrl, EngineError, FrameCause, NavigationId, RequestDestination, RequestDisposition,
    ResourceRequest, View, ViewId, document_base_url, has_meta_csp, html_elements,
    is_same_origin_http,
};
use crate::RenderError;
use rarog_dom::{Document, ElementData, NodeId, NodeKind};
use rarog_fetch::{
    CredentialsMode, FetchLimits, FetchRequest, FetchResponse, NetworkRequest, RedirectMode,
    RequestDestination as FetchDestination, RequestMode,
};
use rarog_resources::{DecodedImage, ImageResourceLimits};
use rarog_script::{
    DocumentScriptRuntime, MAX_DOCUMENT_CLASS_CODE_UNITS, MAX_DOCUMENT_SCRIPT_BYTES,
    MAX_DOCUMENT_TITLE_CODE_UNITS, MAX_TEXT_CODE_UNITS, MAX_TEXT_TARGETS, ScriptErrorKind,
    ScriptSource, TextTarget,
};
use rarog_url::WebUrl;
use std::{collections::BTreeMap, fmt};

pub(super) enum ControlEvent<'a> {
    Click,
    Submit(NodeId),
    BeforeInput(rarog_script::TextEdit<'a>),
    Input(&'a str),
    Change(&'a str),
}

const MAX_DOCUMENT_SUBRESOURCES: usize = 64;
const MAX_SUBRESOURCE_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocumentSubresourceId {
    view: ViewId,
    navigation: NavigationId,
    node: NodeId,
}

impl DocumentSubresourceId {
    pub fn navigation(self) -> NavigationId {
        self.navigation
    }
}

#[derive(Debug)]
pub struct DocumentSubresource {
    id: DocumentSubresourceId,
    destination: RequestDestination,
    request: NetworkRequest,
}

impl DocumentSubresource {
    pub fn destination(&self) -> RequestDestination {
        self.destination
    }

    pub fn into_parts(self) -> (DocumentSubresourceId, NetworkRequest) {
        (self.id, self.request)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentSubresourceError {
    InvalidResponse,
    ByteLimitExceeded,
    UnsupportedContentType,
    InvalidStylesheetEncoding,
    InvalidScriptEncoding,
    UnexpectedDestination,
    ScriptNotReady,
    ScriptEvaluationFailed(ScriptErrorKind),
    ScriptMutationFailed,
    ImageDecodeFailed,
    Render(RenderError),
}

impl fmt::Display for DocumentSubresourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidResponse => {
                formatter.write_str("expected a full response from the requested URL")
            }
            Self::ByteLimitExceeded => {
                formatter.write_str("document subresource byte limit exceeded")
            }
            Self::UnsupportedContentType => {
                formatter.write_str("unsupported document subresource Content-Type")
            }
            Self::InvalidStylesheetEncoding => {
                formatter.write_str("linked stylesheet must be valid UTF-8")
            }
            Self::InvalidScriptEncoding => {
                formatter.write_str("external script must be valid UTF-8")
            }
            Self::UnexpectedDestination => {
                formatter.write_str("document resource requires a different completion method")
            }
            Self::ScriptNotReady => formatter
                .write_str("complete other document resources before evaluating a deferred script"),
            Self::ScriptEvaluationFailed(kind) => {
                write!(formatter, "deferred document script failed ({kind:?})")
            }
            Self::ScriptMutationFailed => {
                formatter.write_str("document script edits could not be committed")
            }
            Self::ImageDecodeFailed => {
                formatter.write_str("embedder could not decode the raster image")
            }
            Self::Render(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for DocumentSubresourceError {}

struct PendingSubresource {
    url: WebUrl,
    destination: RequestDestination,
    limit: usize,
}

#[derive(Default)]
pub(super) struct DocumentSubresources {
    pub(super) navigation: Option<NavigationId>,
    pending: BTreeMap<DocumentSubresourceId, PendingSubresource>,
    interactive: Option<(rarog_script::RealmId, Vec<NodeId>)>,
    accepted_bytes: usize,
    pub(super) presentation_pending: bool,
}

impl View {
    /// Return the root HTML element's class attribute in the parsed document.
    pub fn document_element_class(&self) -> Option<&str> {
        let (_, element) = document_element(self.session.as_ref()?.document())?;
        element.attributes.get("class").map(String::as_str)
    }

    /// The first HTML title with ASCII whitespace collapsed, bounded for host presentation.
    pub fn document_title(&self) -> Option<String> {
        let document = self.session.as_ref()?.document();
        let id = title_element(document)?;
        let mut result = String::new();
        let mut space = false;
        let mut units = 0;
        for child in document.children(id)? {
            if let NodeKind::Text(text) = &document.node(*child)?.kind {
                for ch in text.chars() {
                    if ch.is_ascii_whitespace() {
                        space = !result.is_empty();
                        continue;
                    }
                    units += usize::from(space) + ch.len_utf16();
                    if units > MAX_DOCUMENT_TITLE_CODE_UNITS {
                        return None;
                    }
                    if space {
                        result.push(' ');
                        space = false;
                    }
                    result.push(ch);
                }
            }
        }
        Some(result)
    }

    /// Discover a bounded batch for a committed network document after its first render.
    /// The embedder sends each request through the document's Host network capability.
    pub fn begin_document_subresources(&mut self) -> Result<Vec<DocumentSubresource>, EngineError> {
        self.discover_document_subresources(false)
    }

    /// Opt in to one external deferred classic script in addition to the ordinary resources.
    /// Complete or cancel the ordinary resources before completing the script.
    pub fn begin_document_subresources_with_deferred_script(
        &mut self,
    ) -> Result<Vec<DocumentSubresource>, EngineError> {
        self.discover_document_subresources(true)
    }

    fn discover_document_subresources(
        &mut self,
        scripts_enabled: bool,
    ) -> Result<Vec<DocumentSubresource>, EngineError> {
        let Some(navigation) = self.document_subresources.navigation else {
            return Ok(Vec::new());
        };
        let document = self
            .session
            .as_ref()
            .ok_or(EngineError::NoActiveRenderSession)?
            .document();
        let (Some(document_url), Some(origin)) = (self.document_url(), &self.document_origin)
        else {
            return Ok(Vec::new());
        };
        let base = document_base_url(document, document_url);

        self.document_subresources.navigation = None;
        if has_meta_csp(document) {
            return Ok(Vec::new());
        }

        let script = if scripts_enabled {
            let mut scripts = html_elements(document)
                .filter(|(_, element)| element.tag_name.as_str() == "script");
            let first = scripts.next();
            first
                .filter(|_| scripts.next().is_none())
                .and_then(|(node, element)| {
                    deferred_script_source(element).map(|source| {
                        (
                            node,
                            (source, RequestDestination::Script, FetchDestination::Script),
                        )
                    })
                })
        } else {
            None
        };
        let ordinary = html_elements(document).filter_map(|(node, element)| {
            supported_resource(element).map(|resource| (node, resource))
        });
        let mut requests = Vec::new();
        for (node, (source, destination, fetch_destination)) in ordinary.chain(script) {
            let Ok(url) = base.join(source).map(|url| url.without_fragment()) else {
                continue;
            };
            if !is_same_origin_http(&url, origin) {
                continue;
            }
            if self.request_resource(ResourceRequest::new(
                BaseUrl::new(url.as_str()),
                destination,
            )) == RequestDisposition::Blocked
            {
                continue;
            }
            let max_response = if destination == RequestDestination::Script {
                MAX_DOCUMENT_SCRIPT_BYTES
            } else {
                MAX_SUBRESOURCE_RESPONSE_BYTES
            };
            let limits = FetchLimits {
                max_response_body_bytes: max_response
                    .min(self.shared.budget.max_document_source_bytes),
                ..FetchLimits::default()
            };
            let Ok(mut fetch) = FetchRequest::try_new(url.clone(), origin.clone(), limits) else {
                continue;
            };
            fetch.set_mode(RequestMode::SameOrigin);
            fetch.set_credentials(CredentialsMode::Omit);
            fetch.set_redirect(RedirectMode::Error);
            fetch.set_destination(fetch_destination);
            let id = DocumentSubresourceId {
                view: self.id,
                navigation,
                node,
            };
            self.document_subresources.pending.insert(
                id,
                PendingSubresource {
                    url,
                    destination,
                    limit: limits.max_response_body_bytes,
                },
            );
            requests.push(DocumentSubresource {
                id,
                destination,
                request: fetch.into_network_request(),
            });
            if requests.len() == MAX_DOCUMENT_SUBRESOURCES {
                break;
            }
        }
        Ok(requests)
    }

    /// Invalidate a request before the embedder cancels its corresponding Host operation.
    pub fn cancel_document_subresource(&mut self, id: DocumentSubresourceId) -> bool {
        self.document_subresources.pending.remove(&id).is_some()
    }

    /// Accept a single response. Raster decoding is provided by the embedder and runs
    /// only after the response URL, status, type and byte budget have been checked.
    /// The decoder must enforce the supplied pixel limits before allocating output.
    /// Returns false for a cancelled, already completed or replaced document request.
    pub fn complete_document_subresource(
        &mut self,
        id: DocumentSubresourceId,
        response: FetchResponse,
        decode_image: impl FnOnce(&str, &[u8], ImageResourceLimits) -> Option<DecodedImage>,
    ) -> Result<bool, DocumentSubresourceError> {
        use DocumentSubresourceError as Error;
        if self
            .document_subresources
            .pending
            .get(&id)
            .is_some_and(|resource| resource.destination == RequestDestination::Script)
        {
            return Err(Error::UnexpectedDestination);
        }
        let Some(pending) = self.document_subresources.pending.remove(&id) else {
            return Ok(false);
        };
        validate_response(&pending, &response)?;
        let body = response.body();
        let accepted_bytes = self
            .document_subresources
            .accepted_bytes
            .checked_add(body.len())
            .filter(|&bytes| bytes <= self.shared.budget.max_document_source_bytes)
            .ok_or(Error::ByteLimitExceeded)?;
        let mut types = response.headers().values("content-type");
        let content_type = types.next().ok_or(Error::UnsupportedContentType)?;
        if types.next().is_some() {
            return Err(Error::UnsupportedContentType);
        }
        let mut parameters = content_type.split(';');
        let media_type = parameters
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let Some(session) = self.session.as_mut() else {
            return Ok(false);
        };
        match pending.destination {
            RequestDestination::Style if media_type == "text/css" => {
                if parameters
                    .filter_map(|part| part.split_once('='))
                    .any(|(name, value)| {
                        name.trim().eq_ignore_ascii_case("charset")
                            && !value.trim().trim_matches('"').eq_ignore_ascii_case("utf-8")
                    })
                {
                    return Err(Error::InvalidStylesheetEncoding);
                }
                let css = std::str::from_utf8(body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body))
                    .map_err(|_| Error::InvalidStylesheetEncoding)?;
                session
                    .install_linked_stylesheet(id.node, css.to_owned())
                    .map_err(Error::Render)?;
            }
            RequestDestination::Image
                if matches!(
                    media_type.as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                ) =>
            {
                let image = decode_image(&media_type, body, session.image_resources().limits())
                    .ok_or(Error::ImageDecodeFailed)?;
                session
                    .install_document_image(id.node, image)
                    .map_err(Error::Render)?;
            }
            _ => return Err(Error::UnsupportedContentType),
        }
        self.document_subresources.accepted_bytes = accepted_bytes;
        self.document_subresources.presentation_pending = true;
        self.frame_scheduler.request(FrameCause::ResourceReady);
        Ok(true)
    }

    /// Run the validated response in the supplied qualification runtime and commit its staged edits.
    pub fn complete_deferred_document_script(
        &mut self,
        id: DocumentSubresourceId,
        response: FetchResponse,
        runtime: &mut impl DocumentScriptRuntime,
    ) -> Result<bool, DocumentSubresourceError> {
        use DocumentSubresourceError as Error;
        let pending = &mut self.document_subresources.pending;
        let Some(script) = pending.get(&id) else {
            return Ok(false);
        };
        if script.destination != RequestDestination::Script {
            return Err(Error::UnexpectedDestination);
        }
        if pending.len() != 1 {
            return Err(Error::ScriptNotReady);
        }
        let Some(script) = pending.remove(&id) else {
            return Ok(false);
        };
        validate_response(&script, &response)?;
        let body = response.body();
        let accepted_bytes = self
            .document_subresources
            .accepted_bytes
            .checked_add(body.len())
            .filter(|&bytes| bytes <= self.shared.budget.max_document_source_bytes)
            .ok_or(Error::ByteLimitExceeded)?;
        let mut types = response.headers().values("content-type");
        let mut media = types
            .next()
            .ok_or(Error::UnsupportedContentType)?
            .split(';');
        if types.next().is_some() || !media.next().is_some_and(javascript_type) {
            return Err(Error::UnsupportedContentType);
        }
        if media.any(|part| {
            part.split_once('=').is_some_and(|(key, value)| {
                key.trim().eq_ignore_ascii_case("charset")
                    && !value.trim().trim_matches('"').eq_ignore_ascii_case("utf-8")
            })
        }) {
            return Err(Error::InvalidScriptEncoding);
        }
        let source = std::str::from_utf8(body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body))
            .map_err(|_| Error::InvalidScriptEncoding)?;
        let initial_title = self.document_title();
        let Some(session) = self.session.as_mut() else {
            return Ok(false);
        };
        let Some((_, attributes)) = document_element(session.document()) else {
            return Ok(false);
        };
        if initial_title.is_none() && title_element(session.document()).is_some() {
            return Err(Error::ByteLimitExceeded);
        }
        let initial_class = attributes.attributes.get("class").map(String::as_str);
        self.document_subresources.accepted_bytes = accepted_bytes;
        let (nodes, targets) = text_targets(session.document());
        let edits = runtime
            .evaluate_with_text_targets(
                ScriptSource::named(source, script.url.as_str()),
                initial_class,
                initial_title.as_deref().unwrap_or_default(),
                &targets,
            )
            .map_err(|error| Error::ScriptEvaluationFailed(error.kind))?;
        let result = self.apply_script_edits(&nodes, edits);
        if result.is_err() {
            runtime.clear_document();
        }
        self.document_subresources.interactive =
            runtime.active_document().map(|binding| (binding, nodes));
        result
    }

    pub(super) fn retire_script(&mut self, runtime: &mut dyn DocumentScriptRuntime) {
        if let Some((binding, _)) = self.document_subresources.interactive.take() {
            if runtime.active_document() == Some(binding) {
                runtime.clear_document();
            }
        }
    }

    pub(super) fn scripted_button(&self, node: NodeId) -> bool {
        self.document_subresources
            .interactive
            .as_ref()
            .is_some_and(|(_, nodes)| nodes.contains(&node))
            && self
                .session
                .as_ref()
                .is_some_and(|session| button_enabled(session.document(), node))
    }

    pub(super) fn activate_element(
        &mut self,
        node: NodeId,
        runtime: Option<&mut dyn DocumentScriptRuntime>,
    ) -> Result<Option<super::NavigationStartOutcome>, super::NavigationError> {
        if self.scripted_button(node) {
            if let Some(runtime) = runtime {
                self.dispatch_control_event(node, runtime, ControlEvent::Click)?;
            }
            return Ok(None);
        }
        let Some((url, form)) = self.activation_target(node) else {
            return Ok(None);
        };
        if let (Some(form), Some((binding, nodes))) =
            (form, &self.document_subresources.interactive)
        {
            if nodes.contains(&form) {
                let Some(runtime) = runtime else {
                    return Ok(None);
                };
                if self.pending_navigation.is_some()
                    || runtime.active_document() != Some(*binding)
                    || self.dispatch_control_event(form, runtime, ControlEvent::Submit(node))?
                {
                    return Ok(None);
                }
            }
        }
        self.begin_user_navigation(Some(url))
    }

    pub(super) fn dispatch_control_event(
        &mut self,
        node: NodeId,
        runtime: &mut dyn DocumentScriptRuntime,
        event: ControlEvent<'_>,
    ) -> Result<bool, super::NavigationError> {
        let Some((binding, nodes)) = self.document_subresources.interactive.as_ref() else {
            return Ok(false);
        };
        if runtime.active_document() != Some(*binding) || self.pending_navigation.is_some() {
            return Ok(false);
        }
        let Some(index) = nodes.iter().position(|id| *id == node) else {
            return Ok(false);
        };
        let nodes = nodes.clone();
        let ordinary = |edits| rarog_script::ControlEventResult {
            edits,
            default_prevented: false,
        };
        let result = match event {
            ControlEvent::Submit(button) => {
                runtime.dispatch_submit(*binding, index, nodes.iter().position(|id| *id == button))
            }
            ControlEvent::BeforeInput(data) => runtime.dispatch_before_input(*binding, index, data),
            ControlEvent::Input(value) => {
                runtime.dispatch_input(*binding, index, value).map(ordinary)
            }
            ControlEvent::Change(value) => runtime
                .dispatch_change(*binding, index, value)
                .map(ordinary),
            ControlEvent::Click => runtime.dispatch_click(*binding, index).map(ordinary),
        }
        .map_err(|error| DocumentSubresourceError::ScriptEvaluationFailed(error.kind))
        .and_then(|result| {
            self.apply_script_edits(&nodes, result.edits)?;
            Ok(result.default_prevented)
        });
        if result.is_err() {
            runtime.clear_document();
        }
        if runtime.active_document().is_none() {
            self.document_subresources.interactive = None;
        }
        result.map_err(|error| {
            super::NavigationError::new(
                super::NavigationErrorKind::DocumentScriptFailed,
                error.to_string(),
            )
        })
    }

    fn apply_script_edits(
        &mut self,
        nodes: &[NodeId],
        edits: rarog_script::ScriptEdits,
    ) -> Result<bool, DocumentSubresourceError> {
        use DocumentSubresourceError as Error;
        let session = self.session.as_mut().ok_or(Error::ScriptMutationFailed)?;
        let (element, _) =
            document_element(session.document()).ok_or(Error::ScriptMutationFailed)?;
        let updates = edits.document;
        for (value, limit) in [
            (&updates.class_name, MAX_DOCUMENT_CLASS_CODE_UNITS),
            (&updates.title, MAX_DOCUMENT_TITLE_CODE_UNITS),
        ] {
            if value
                .as_ref()
                .is_some_and(|s| s.encode_utf16().take(limit + 1).count() > limit)
            {
                return Err(Error::ByteLimitExceeded);
            }
        }
        if updates.title.is_some() || !edits.elements.is_empty() {
            // Validate structural edits and the class write together before publishing either.
            let mut candidate = session.document().clone();
            if let Some(title) = updates.title {
                write_title(&mut candidate, title)?;
            }
            if edits.elements.len() > nodes.len() {
                return Err(Error::ScriptMutationFailed);
            }
            let mut used = [false; MAX_TEXT_TARGETS];
            for edit in edits.elements {
                let index = edit.index;
                let node = *nodes.get(index).ok_or(Error::ScriptMutationFailed)?;
                if std::mem::replace(&mut used[index], true) {
                    return Err(Error::ScriptMutationFailed);
                }
                if super::html_ancestor_path(&candidate, node)
                    .next()
                    .is_some_and(|(_, element)| match element.tag_name.as_str() {
                        "form" => true,
                        "button" => !button_enabled(&candidate, node),
                        "input" => edit.text.is_some(),
                        _ => false,
                    })
                {
                    return Err(Error::ScriptMutationFailed);
                }
                if let Some(text) = edit.text {
                    if text.encode_utf16().take(MAX_TEXT_CODE_UNITS + 1).count()
                        > MAX_TEXT_CODE_UNITS
                    {
                        return Err(Error::ByteLimitExceeded);
                    }
                    write_text(&mut candidate, node, text)?;
                }
                if let Some(class) = edit.class_name {
                    if class
                        .encode_utf16()
                        .take(MAX_DOCUMENT_CLASS_CODE_UNITS + 1)
                        .count()
                        > MAX_DOCUMENT_CLASS_CODE_UNITS
                    {
                        return Err(Error::ByteLimitExceeded);
                    }
                    candidate
                        .set_attribute(node, "class", class)
                        .map_err(|_| Error::ScriptMutationFailed)?;
                }
            }
            if let Some(class) = updates.class_name {
                candidate
                    .set_attribute(element, "class", class)
                    .map_err(|_| Error::ScriptMutationFailed)?;
            }
            crate::validate_document_limits(&candidate, session.limits)
                .map_err(|_| Error::ScriptMutationFailed)?;
            session.document = candidate;
        } else if let Some(class) = updates.class_name {
            session
                .document_mut()
                .set_attribute(element, "class", class)
                .map_err(|_| Error::ScriptMutationFailed)?;
        } else {
            return Ok(true);
        }
        self.frame_scheduler.request(FrameCause::SceneChange);
        Ok(true)
    }
}

fn button_enabled(document: &Document, node: NodeId) -> bool {
    let mut path = super::html_ancestor_path(document, node);
    let Some((_, element)) = path.next() else {
        return false;
    };
    element.tag_name.as_str() == "button"
        && element
            .attributes
            .get("type")
            .is_some_and(|value| value.eq_ignore_ascii_case("button"))
        && !element.attributes.contains_key("disabled")
        && !element.attributes.contains_key("inert")
        && !element.attributes.contains_key("hidden")
        && !path.any(|(_, parent)| {
            parent.attributes.contains_key("inert")
                || parent.attributes.contains_key("hidden")
                || matches!(parent.tag_name.as_str(), "datalist" | "select")
                || (parent.tag_name.as_str() == "fieldset"
                    && parent.attributes.contains_key("disabled"))
        })
}

fn text_targets(document: &Document) -> (Vec<NodeId>, Vec<TextTarget<'_>>) {
    let mut nodes = Vec::new();
    let mut targets = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut remaining = MAX_TEXT_CODE_UNITS;
    for (node, element) in html_elements(document) {
        let Some(id) = element.attributes.get("id").filter(|id| !id.is_empty()) else {
            continue;
        };
        if seen.len() == MAX_TEXT_TARGETS {
            break;
        }
        if !seen.insert(id) {
            continue;
        }
        use rarog_script::TargetKind;
        let kind = match element.tag_name.as_str() {
            "button" if button_enabled(document, node) => TargetKind::Button,
            "form"
                if element
                    .attributes
                    .get("method")
                    .is_none_or(|method| method.eq_ignore_ascii_case("get")) =>
            {
                TargetKind::Form
            }
            "button"
                if element
                    .attributes
                    .get("type")
                    .is_none_or(|kind| kind.eq_ignore_ascii_case("submit"))
                    && !element.attributes.contains_key("disabled")
                    && !element.attributes.contains_key("form")
                    && super::html_ancestor_path(document, node)
                        .any(|(_, parent)| parent.tag_name.as_str() == "form") =>
            {
                TargetKind::Submitter
            }
            "input" => {
                let Some(value) = super::forms::text_input_default(document, node, element) else {
                    continue;
                };
                TargetKind::TextInput(value)
            }
            "p" | "span" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => TargetKind::Text,
            _ => continue,
        };
        let event_only = matches!(kind, TargetKind::Form | TargetKind::Submitter);
        let text = match document.children(node) {
            _ if event_only => "",
            Some([]) => "",
            Some([child]) => match document.node(*child).map(|child| &child.kind) {
                Some(NodeKind::Text(text)) => text.as_str(),
                _ => continue,
            },
            _ => continue,
        };
        let class_name = if event_only {
            None
        } else {
            element.attributes.get("class").map(String::as_str)
        };
        let initial = match &kind {
            TargetKind::TextInput(value) => value.as_str(),
            _ => "",
        };
        let units = id
            .encode_utf16()
            .chain(text.encode_utf16())
            .chain(initial.encode_utf16())
            .chain(class_name.unwrap_or_default().encode_utf16())
            .take(remaining + 1)
            .count();
        if units > remaining {
            continue;
        }
        remaining -= units;
        nodes.push(node);
        targets.push(TextTarget {
            kind,
            id,
            text,
            class_name,
        });
    }
    (nodes, targets)
}

fn title_element(document: &Document) -> Option<NodeId> {
    html_elements(document)
        .find(|(_, e)| e.tag_name.as_str() == "title")
        .map(|(id, _)| id)
}

fn write_title(document: &mut Document, text: String) -> Result<(), DocumentSubresourceError> {
    use DocumentSubresourceError::ScriptMutationFailed;
    let title = match title_element(document) {
        Some(id) => id,
        None => {
            let (head, _) = html_elements(document)
                .find(|(_, e)| e.tag_name.as_str() == "head")
                .ok_or(ScriptMutationFailed)?;
            document
                .append_new(head, NodeKind::Element(ElementData::html("title")))
                .map_err(|_| ScriptMutationFailed)?
        }
    };
    write_text(document, title, text)
}

fn write_text(
    document: &mut Document,
    node: NodeId,
    text: String,
) -> Result<(), DocumentSubresourceError> {
    use DocumentSubresourceError::ScriptMutationFailed;
    match document.children(node).ok_or(ScriptMutationFailed)? {
        [] => {}
        &[child] if text.is_empty() => {
            return document.detach(child).map_err(|_| ScriptMutationFailed);
        }
        &[child] => {
            return document
                .set_text(child, text)
                .map_err(|_| ScriptMutationFailed);
        }
        _ => return Err(ScriptMutationFailed),
    }
    if !text.is_empty() {
        document
            .append_new(node, NodeKind::Text(text))
            .map_err(|_| ScriptMutationFailed)?;
    }
    Ok(())
}

fn document_element(document: &Document) -> Option<(NodeId, &ElementData)> {
    html_elements(document).find(|(_, element)| element.tag_name.as_str() == "html")
}

fn validate_response(
    pending: &PendingSubresource,
    response: &FetchResponse,
) -> Result<(), DocumentSubresourceError> {
    use DocumentSubresourceError as Error;
    if response.url() != Some(&pending.url)
        || !response.is_success()
        || matches!(response.status(), 204..=206)
    {
        return Err(Error::InvalidResponse);
    }
    if response.body().len() > pending.limit {
        return Err(Error::ByteLimitExceeded);
    }
    Ok(())
}

fn javascript_type(value: &str) -> bool {
    let value = value.trim();
    value.eq_ignore_ascii_case("text/javascript")
        || value.eq_ignore_ascii_case("application/javascript")
}

fn deferred_script_source(element: &ElementData) -> Option<&str> {
    let attributes = &element.attributes;
    if !attributes.contains_key("defer")
        || [
            "async",
            "nomodule",
            "crossorigin",
            "integrity",
            "charset",
            "language",
            "for",
            "event",
        ]
        .iter()
        .any(|name| attributes.contains_key(*name))
        || attributes
            .get("type")
            .is_some_and(|value| !value.trim().is_empty() && !javascript_type(value))
    {
        return None;
    }
    let value = attributes.get("src")?.trim();
    (!value.is_empty()).then_some(value)
}

fn attr_is(element: &ElementData, name: &str, value: &str) -> bool {
    element
        .attributes
        .get(name)
        .is_some_and(|attr| attr.trim().eq_ignore_ascii_case(value))
}

fn supported_resource(
    element: &ElementData,
) -> Option<(&str, RequestDestination, FetchDestination)> {
    let attributes = &element.attributes;
    if attributes.contains_key("crossorigin") || attributes.contains_key("integrity") {
        return None;
    }
    let (attribute, destination, fetch_destination) = match element.tag_name.as_str() {
        "link"
            if !attributes.contains_key("disabled")
                && attributes.get("media").is_none_or(|value| {
                    value.trim().is_empty() || value.trim().eq_ignore_ascii_case("all")
                })
                && attributes.get("type").is_none_or(|value| {
                    value.trim().is_empty() || value.trim().eq_ignore_ascii_case("text/css")
                })
                && attributes.get("rel").is_some_and(|value| {
                    value
                        .split_ascii_whitespace()
                        .any(|token| token.eq_ignore_ascii_case("stylesheet"))
                        && !value
                            .split_ascii_whitespace()
                            .any(|token| token.eq_ignore_ascii_case("alternate"))
                }) =>
        {
            ("href", RequestDestination::Style, FetchDestination::Style)
        }
        "img" if !attributes.contains_key("srcset") && !attr_is(element, "loading", "lazy") => {
            ("src", RequestDestination::Image, FetchDestination::Image)
        }
        _ => return None,
    };
    let source = attributes
        .get(attribute)?
        .trim_matches(|character: char| character.is_ascii_whitespace());
    (!source.is_empty()).then_some((source, destination, fetch_destination))
}
