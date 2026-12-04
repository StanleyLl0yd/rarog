use super::{
    BaseUrl, EngineError, FrameCause, NavigationId, RequestDestination, RequestDisposition,
    ResourceRequest, View, ViewId,
};
use crate::RenderError;
use rarog_dom::{Document, ElementData, Namespace, NodeId, NodeKind};
use rarog_fetch::{
    CredentialsMode, FetchLimits, FetchRequest, FetchResponse, NetworkRequest, RedirectMode,
    RequestDestination as FetchDestination, RequestMode,
};
use rarog_resources::{DecodedImage, ImageResourceLimits};
use rarog_url::WebUrl;
use std::{collections::BTreeMap, fmt};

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
    accepted_bytes: usize,
    pub(super) presentation_pending: bool,
}

impl View {
    /// Discover a bounded batch for a committed network document after its first render.
    /// The embedder sends each request through the document's Host network capability.
    pub fn begin_document_subresources(&mut self) -> Result<Vec<DocumentSubresource>, EngineError> {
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
        let base = html_elements(document)
            .find_map(|(_, element)| {
                (element.tag_name.as_str() == "base")
                    .then(|| element.attributes.get("href"))
                    .flatten()
            })
            .and_then(|href| document_url.join(href).ok())
            .unwrap_or_else(|| document_url.clone());

        self.document_subresources.navigation = None;
        if html_elements(document).any(|(_, element)| {
            element.tag_name.as_str() == "meta"
                && attr_is(element, "http-equiv", "content-security-policy")
        }) {
            return Ok(Vec::new());
        }

        let limits = FetchLimits {
            max_response_body_bytes: MAX_SUBRESOURCE_RESPONSE_BYTES
                .min(self.shared.budget.max_document_source_bytes),
            ..FetchLimits::default()
        };
        let mut requests = Vec::new();
        for (node, element) in html_elements(document) {
            let Some((source, destination, fetch_destination)) = supported_resource(element) else {
                continue;
            };
            let Ok(url) = base.join(source).map(|url| url.without_fragment()) else {
                continue;
            };
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.origin().as_ref() != Ok(origin)
            {
                continue;
            }
            if self.request_resource(ResourceRequest::new(
                BaseUrl::new(url.as_str()),
                destination,
            )) == RequestDisposition::Blocked
            {
                continue;
            }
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
        let Some(pending) = self.document_subresources.pending.remove(&id) else {
            return Ok(false);
        };
        if response.url() != Some(&pending.url)
            || !response.is_success()
            || matches!(response.status(), 204..=206)
        {
            return Err(Error::InvalidResponse);
        }
        let body = response.body();
        let accepted_bytes = self
            .document_subresources
            .accepted_bytes
            .checked_add(body.len())
            .filter(|&bytes| bytes <= self.shared.budget.max_document_source_bytes)
            .ok_or(Error::ByteLimitExceeded)?;
        if body.len() > pending.limit {
            return Err(Error::ByteLimitExceeded);
        }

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
}

fn html_elements(document: &Document) -> impl Iterator<Item = (NodeId, &ElementData)> {
    let mut stack = vec![document.root()];
    std::iter::from_fn(move || {
        while let Some(id) = stack.pop() {
            let node = document.node(id)?;
            if let NodeKind::Element(element) = &node.kind {
                if element.namespace == Namespace::Html {
                    if !matches!(
                        element.tag_name.as_str(),
                        "template" | "picture" | "noscript"
                    ) {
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
