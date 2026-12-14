use rarog_engine::{
    DEFAULT_MAX_DOCUMENT_SOURCE_BYTES, DocumentSubresource, DocumentSubresourceId, Engine,
    FormInputOutcome, NavigationCompletion, NavigationExchangeId, NavigationProgress,
    NavigationRequest, NavigationStart, NavigationStartOutcome, NavigationTransportRequest,
    RenderOptions, RequestDestination, View, ViewOptions,
};
use rarog_fetch::{
    CredentialsMode, DEFAULT_MAX_HEADER_BYTES, FetchError, FetchErrorKind, FetchResponse,
    HeaderList, NetworkCapability, NetworkPoll, NetworkRequest, NetworkTicket,
};
use rarog_host::{HostControlPlane, HostLimits, NavigationContextCapability};
use rarog_platform::{
    KeyState, KeyValue, KeyboardInputEvent, ModifierState, PhysicalKey, PlatformInputEvent,
    PlatformPoint, PointerAction, PointerButton, PointerButtons, PointerInputEvent, PointerKind,
    TextInputEvent,
};
use rarog_resources::{DecodedImage, ImageResourceLimits};
#[cfg(feature = "spidermonkey-qualification")]
use rarog_script_spidermonkey::SpiderMonkeyEngine;
use rarog_types::{Color, Point, Size};
use std::collections::VecDeque;
use std::error::Error;
use std::io::{self, Cursor, Read};
use std::num::NonZeroU64;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};
use ureq::tls::{RootCerts, TlsConfig};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const RENDER_TIMEOUT: Duration = Duration::from_secs(30);

pub enum PageAction {
    FollowLink(String),
    ClickLink(Point),
    SubmitGetForm {
        field_id: String,
        text: String,
        point: Point,
    },
    EditText {
        text: String,
        point: Point,
        edits: Vec<FormEdit>,
        submit: bool,
    },
}

pub enum FormEdit {
    Input(PlatformInputEvent),
    Mouse { start: Point, end: Option<Point> },
}

pub fn render_url(
    url: &str,
    output: &str,
    selection: Option<PageAction>,
) -> Result<(), Box<dyn Error>> {
    let page = render_document(url, selection, &mut NetworkTransport::new()?)?;
    std::fs::write(output, page.ppm)?;
    println!("Rarog rendered network document -> {output}");
    println!("display commands: {}", page.display_commands);
    println!("subresources loaded: {}/{}", page.loaded, page.discovered);
    Ok(())
}

fn agent(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(proxy)
        .max_redirects(0)
        .http_status_as_error(false)
        .max_response_header_size(DEFAULT_MAX_HEADER_BYTES)
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

struct HttpNetwork {
    agent: ureq::Agent,
    deadline: Instant,
    next_ticket: NonZeroU64,
    pending: Option<(NetworkTicket, NetworkRequest)>,
}

impl HttpNetwork {
    fn new(agent: ureq::Agent) -> Self {
        Self {
            agent,
            deadline: Instant::now() + RENDER_TIMEOUT,
            next_ticket: NonZeroU64::MIN,
            pending: None,
        }
    }

    fn take_request(&mut self, ticket: NetworkTicket) -> Result<NetworkRequest, FetchError> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(active, _)| *active == ticket)
        {
            if let Some((_, request)) = self.pending.take() {
                return Ok(request);
            }
        }
        Err(FetchError::new(
            FetchErrorKind::InvalidNetworkTicket,
            "unknown HTTP request ticket",
        ))
    }

    fn exchange(&self, request: NetworkRequest) -> Result<FetchResponse, FetchError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(FetchError::network("render network deadline exceeded"));
        }
        let mut wire_request = self
            .agent
            .get(request.url().as_str())
            .config()
            .timeout_global(Some(remaining.min(REQUEST_TIMEOUT)))
            .build()
            .header("Accept-Encoding", "identity");
        for header in request.headers().iter() {
            let forward = match header.name() {
                "authorization" | "cookie" => request.credentials() == CredentialsMode::Include,
                "accept" | "accept-language" | "user-agent" => true,
                _ => false,
            };
            if forward {
                wire_request = wire_request.header(header.name(), header.value());
            }
        }
        let mut response = wire_request.call().map_err(http_error)?;
        let status = response.status();
        let mut headers = HeaderList::default();
        for (name, value) in response.headers() {
            let value = value.to_str().map_err(|_| {
                FetchError::new(
                    FetchErrorKind::InvalidHeaderValue,
                    "non-ASCII HTTP response header",
                )
            })?;
            headers.append(name.as_str(), value)?;
        }
        let limit = request
            .max_response_body_bytes()
            .min(DEFAULT_MAX_DOCUMENT_SOURCE_BYTES);
        let mut body = Vec::new();
        if !status.is_redirection() {
            if headers
                .values("content-encoding")
                .any(|value| !value.eq_ignore_ascii_case("identity"))
            {
                return Err(FetchError::policy("unsupported HTTP response encoding"));
            }
            response
                .body_mut()
                .as_reader()
                .take(limit as u64 + 1)
                .read_to_end(&mut body)
                .map_err(|error| {
                    FetchError::network(format!("HTTP response body failed: {}", error.kind()))
                })?;
        }
        FetchResponse::try_new(
            Some(request.url().clone()),
            status.as_u16(),
            headers,
            body,
            limit,
        )
    }
}

impl NetworkCapability for HttpNetwork {
    fn start(&mut self, request: NetworkRequest) -> Result<NetworkTicket, FetchError> {
        if request.method().as_str() != "GET"
            || request.body().is_some()
            || !matches!(request.url().scheme(), "http" | "https")
            || !request.url().username().is_empty()
            || request.url().password().is_some()
        {
            return Err(FetchError::policy(
                "shell transport requires a bodyless HTTP(S) GET without URL credentials",
            ));
        }
        if self.pending.is_some() {
            return Err(FetchError::policy(
                "shell transport already has a pending request",
            ));
        }
        let ticket = NetworkTicket::new(self.next_ticket);
        self.next_ticket = self
            .next_ticket
            .checked_add(1)
            .ok_or_else(|| FetchError::policy("shell network ticket space exhausted"))?;
        self.pending = Some((ticket, request));
        Ok(ticket)
    }

    fn poll(&mut self, ticket: NetworkTicket) -> Result<NetworkPoll, FetchError> {
        let request = self.take_request(ticket)?;
        Ok(NetworkPoll::Complete(self.exchange(request)?))
    }

    fn cancel(&mut self, ticket: NetworkTicket) -> Result<(), FetchError> {
        self.take_request(ticket).map(|_| ())
    }
}

fn http_error(error: ureq::Error) -> FetchError {
    let message = match error {
        ureq::Error::Timeout(_) => "HTTP exchange timed out",
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "HTTP TLS verification or handshake failed",
        ureq::Error::HostNotFound => "HTTP hostname resolution failed",
        ureq::Error::LargeResponseHeader(..) => "HTTP response headers exceeded their limit",
        _ => "HTTP exchange failed",
    };
    FetchError::network(message)
}

fn host_exchange(
    host: &mut HostControlPlane,
    capability: NavigationContextCapability,
    request: NetworkRequest,
    network: &mut HttpNetwork,
) -> Result<FetchResponse, Box<dyn Error>> {
    let operation =
        host.start_navigation_context_network_operation(capability, request, network)?;
    match host.poll_navigation_context_network_operation(capability, operation, network)? {
        NetworkPoll::Complete(response) => Ok(response),
        NetworkPoll::Pending => {
            host.cancel_navigation_context_network_operation(capability, operation, network)?;
            Err("shell transport did not complete its exchange".into())
        }
    }
}

pub enum NetworkJob {
    Document(NavigationTransportRequest),
    Subresource(DocumentSubresource),
}

pub enum NetworkReply {
    Document(NavigationExchangeId, Result<FetchResponse, String>),
    Subresource(
        DocumentSubresourceId,
        RequestDestination,
        Result<FetchResponse, String>,
    ),
}

/// Host-authorized HTTP transport for one shell view.
struct NetworkTransport {
    host: HostControlPlane,
    capability: Option<NavigationContextCapability>,
    network: HttpNetwork,
}

impl NetworkTransport {
    fn new() -> Result<Self, Box<dyn Error>> {
        Self::with_agent(agent(ureq::Proxy::try_from_env()))
    }

    fn with_agent(agent: ureq::Agent) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            host: HostControlPlane::try_new(HostLimits {
                max_network_operations: 1,
                ..HostLimits::default()
            })?,
            capability: None,
            network: HttpNetwork::new(agent),
        })
    }

    fn restart_navigation_budget(&mut self) {
        self.network.deadline = Instant::now() + RENDER_TIMEOUT;
    }

    fn fetch(&mut self, job: NetworkJob) -> NetworkReply {
        match job {
            NetworkJob::Document(document) => {
                let exchange = document.exchange();
                let (_, request) = document.into_parts();
                let response = self
                    .fetch_document(request)
                    .map_err(|error| error.to_string());
                NetworkReply::Document(exchange, response)
            }
            NetworkJob::Subresource(resource) => {
                let destination = resource.destination();
                let (id, request) = resource.into_parts();
                let response = self.exchange(request).map_err(|error| error.to_string());
                NetworkReply::Subresource(id, destination, response)
            }
        }
    }

    fn fetch_document(&mut self, request: NetworkRequest) -> Result<FetchResponse, Box<dyn Error>> {
        if let Some(capability) = self.capability {
            self.host
                .navigate_navigation_context(capability.context(), request.url())?;
        } else {
            let context = self.host.open_navigation_context(request.url())?;
            self.capability = Some(
                self.host
                    .grant_navigation_context_network_capability(context.context())?,
            );
        }
        self.exchange(request)
    }

    fn exchange(&mut self, request: NetworkRequest) -> Result<FetchResponse, Box<dyn Error>> {
        let capability = self.capability.ok_or("no authorized navigation context")?;
        host_exchange(&mut self.host, capability, request, &mut self.network)
    }
}

/// Run one bounded HTTP exchange at a time away from the window thread.
pub fn start_network_worker(
    deliver: impl FnMut(Result<NetworkReply, String>) -> bool + Send + 'static,
) -> Result<SyncSender<NetworkJob>, io::Error> {
    spawn_worker(NetworkTransport::new, deliver)
}

fn spawn_worker(
    transport: impl FnOnce() -> Result<NetworkTransport, Box<dyn Error>> + Send + 'static,
    mut deliver: impl FnMut(Result<NetworkReply, String>) -> bool + Send + 'static,
) -> Result<SyncSender<NetworkJob>, io::Error> {
    let (sender, receiver) = sync_channel(1);
    std::thread::Builder::new()
        .name("rarog-http".into())
        .spawn(move || {
            let mut transport = match transport() {
                Ok(transport) => transport,
                Err(error) => {
                    deliver(Err(error.to_string()));
                    return;
                }
            };
            while let Ok(job) = receiver.recv() {
                if matches!(&job, NetworkJob::Document(document) if document.exchange().is_initial()) {
                    transport.restart_navigation_budget();
                }
                if !deliver(Ok(transport.fetch(job))) {
                    break;
                }
            }
        })?;
    Ok(sender)
}

/// Applies network replies on the View's owning thread and yields one request at a time.
#[derive(Default)]
pub struct DocumentLoad<'engine> {
    remaining: VecDeque<DocumentSubresource>,
    loaded: usize,
    discovered: usize,
    #[cfg(feature = "spidermonkey-qualification")]
    script_runtime: Option<rarog_script_spidermonkey::SpiderMonkeyRuntime<'engine>>,
    #[cfg(not(feature = "spidermonkey-qualification"))]
    marker: std::marker::PhantomData<&'engine ()>,
}

impl<'engine> DocumentLoad<'engine> {
    /// Opt in to one bounded deferred document script on the View's owning thread.
    pub fn with_deferred_script(
        #[cfg(feature = "spidermonkey-qualification")] engine: &'engine SpiderMonkeyEngine,
    ) -> Result<Self, Box<dyn Error>> {
        #[cfg(feature = "spidermonkey-qualification")]
        {
            Ok(Self {
                script_runtime: Some(engine.create_runtime()?),
                ..Self::default()
            })
        }
        #[cfg(not(feature = "spidermonkey-qualification"))]
        Err("--deferred-script requires a build with --features spidermonkey-qualification".into())
    }

    pub fn complete(
        &mut self,
        view: &mut View,
        reply: NetworkReply,
        viewport: Size,
    ) -> Result<Option<NetworkJob>, Box<dyn Error>> {
        match reply {
            NetworkReply::Document(exchange, response) => {
                let response = response.inspect_err(|_| {
                    view.cancel_navigation_exchange(exchange);
                })?;
                #[cfg(feature = "spidermonkey-qualification")]
                let progress = view.complete_navigation_exchange_with_runtime(
                    exchange,
                    response,
                    self.script_runtime
                        .as_mut()
                        .map(|runtime| runtime as &mut _),
                );
                #[cfg(not(feature = "spidermonkey-qualification"))]
                let progress = view.complete_navigation_exchange(exchange, response);
                match progress {
                    NavigationProgress::Follow(request) => {
                        return Ok(Some(NetworkJob::Document(request)));
                    }
                    NavigationProgress::Complete(NavigationCompletion::Committed(_)) => {}
                    NavigationProgress::Complete(NavigationCompletion::Failed(error)) => {
                        return Err(error.into());
                    }
                    NavigationProgress::Complete(NavigationCompletion::Stale) => {
                        return Err("navigation response was stale".into());
                    }
                }
                view.render(viewport)?;
                self.remaining = self.discover_subresources(view)?.into();
                self.discovered = self.remaining.len();
                self.loaded = 0;
            }
            NetworkReply::Subresource(id, destination, response) => {
                let index = self.discovered - self.remaining.len();
                let result = response.and_then(|response| {
                    self.complete_subresource(view, id, destination, response)
                        .map_err(|error| error.to_string())
                });
                match result {
                    Ok(true) => self.loaded += 1,
                    Ok(false) => eprintln!("rarog-shell: subresource {index} was discarded"),
                    Err(error) => {
                        view.cancel_document_subresource(id);
                        eprintln!("rarog-shell: subresource {index} failed: {error}");
                    }
                }
            }
        }
        Ok(self.remaining.pop_front().map(NetworkJob::Subresource))
    }

    fn discover_subresources(
        &self,
        view: &mut View,
    ) -> Result<Vec<DocumentSubresource>, rarog_engine::EngineError> {
        #[cfg(feature = "spidermonkey-qualification")]
        if self.script_runtime.is_some() {
            return view.begin_document_subresources_with_deferred_script();
        }
        view.begin_document_subresources()
    }

    /// Present script edits before focus changes or text edits need current layout.
    #[cfg(feature = "spidermonkey-qualification")]
    pub fn needs_input_frame(&self, view: &View, event: &PlatformInputEvent) -> bool {
        matches!(
            event,
            PlatformInputEvent::Keyboard(_)
                | PlatformInputEvent::Text(_)
                | PlatformInputEvent::Pointer(PointerInputEvent {
                    action: PointerAction::Down,
                    ..
                })
        ) && self.script_runtime.is_some()
            && !view.pending_frame_reasons().is_empty()
    }

    pub fn handle_input(
        &mut self,
        view: &mut View,
        event: &PlatformInputEvent,
    ) -> Result<Option<NavigationStartOutcome>, rarog_engine::NavigationError> {
        #[cfg(feature = "spidermonkey-qualification")]
        if let Some(runtime) = &mut self.script_runtime {
            return view.handle_scripted_document_input(event, runtime);
        }
        view.handle_document_input(event)
    }

    fn complete_subresource(
        &mut self,
        view: &mut View,
        id: DocumentSubresourceId,
        destination: RequestDestination,
        response: FetchResponse,
    ) -> Result<bool, Box<dyn Error>> {
        if destination == RequestDestination::Script {
            #[cfg(feature = "spidermonkey-qualification")]
            if let Some(runtime) = &mut self.script_runtime {
                return Ok(view.complete_deferred_document_script(id, response, runtime)?);
            }
            return Err("deferred document script was not enabled".into());
        }
        Ok(view.complete_document_subresource(id, response, decode_png)?)
    }
}

struct RenderedPage {
    ppm: Vec<u8>,
    display_commands: usize,
    loaded: usize,
    discovered: usize,
}

fn render_document(
    url: &str,
    selection: Option<PageAction>,
    network: &mut NetworkTransport,
) -> Result<RenderedPage, Box<dyn Error>> {
    let engine = Engine::builder().build()?;
    let mut view = engine.create_view(ViewOptions::default())?;
    let NavigationStartOutcome::Started(start) =
        view.begin_navigation(NavigationRequest::new(url))?
    else {
        return Err("navigation was blocked".into());
    };
    let initial_resources = load_page(&mut view, *start, network)?;
    let (loaded, discovered) = if let Some(selection) = selection {
        if !matches!(&selection, PageAction::FollowLink(_)) {
            view.render(RenderOptions::default().viewport)?;
        }
        let (outcome, missing, blocked) = match selection {
            PageAction::FollowLink(element_id) => (
                view.begin_named_link_navigation(&element_id)?,
                "no eligible same-origin link with that HTML id",
                "link navigation was blocked",
            ),
            PageAction::ClickLink(point) => (
                view.begin_painted_link_navigation(point)?,
                "no eligible same-origin painted link at those coordinates",
                "link navigation was blocked",
            ),
            PageAction::SubmitGetForm {
                field_id,
                text,
                point,
            } => (
                view.begin_painted_get_form_navigation(point, &field_id, &text)?,
                "no eligible same-origin GET form for that field and submit point",
                "form navigation was blocked",
            ),
            PageAction::EditText {
                text,
                point,
                edits,
                submit,
            } => {
                if !view.focus_form_text_input_at(point) {
                    return Err("no eligible painted text input at those coordinates".into());
                }
                let commit = PlatformInputEvent::Text(TextInputEvent::Commit { text });
                for edit in std::iter::once(FormEdit::Input(commit)).chain(edits) {
                    match edit {
                        FormEdit::Input(event) => {
                            if view.handle_form_input(&event)?
                                == FormInputOutcome::TextLimitExceeded
                            {
                                return Err("text input limit exceeded".into());
                            }
                        }
                        FormEdit::Mouse { start, end } => {
                            view.render(RenderOptions::default().viewport)?;
                            view.handle_form_input(&mouse_event(PointerAction::Down, start))?;
                            if let Some(end) = end {
                                view.handle_form_input(&mouse_event(PointerAction::Move, end))?;
                            }
                            view.handle_form_input(&mouse_event(
                                PointerAction::Up,
                                end.unwrap_or(start),
                            ))?;
                        }
                    }
                }
                if !submit {
                    return render_page(&mut view, initial_resources);
                }
                view.render(RenderOptions::default().viewport)?;
                let outcome = match view.handle_form_input(&keyboard_press("Enter", false)?)? {
                    FormInputOutcome::Submission(outcome) => Some(outcome),
                    _ => None,
                };
                (
                    outcome,
                    "the focused text input has no eligible same-origin GET submission",
                    "form navigation was blocked",
                )
            }
        };
        let start = match outcome {
            Some(NavigationStartOutcome::Started(start)) => start,
            Some(NavigationStartOutcome::Blocked) => return Err(blocked.into()),
            None => return Err(missing.into()),
        };
        load_page(&mut view, *start, network)?
    } else {
        initial_resources
    };
    render_page(&mut view, (loaded, discovered))
}

pub fn viewport_coordinate(value: &str) -> Option<f32> {
    value
        .parse()
        .ok()
        .filter(|value: &f32| value.is_finite() && *value >= 0.0)
}

pub fn form_edit(edit: &str) -> Option<FormEdit> {
    for (prefix, is_drag) in [("Click=", false), ("Drag=", true)] {
        if let Some(positions) = edit.strip_prefix(prefix) {
            let mut coordinates = positions.split(',');
            let mut point = || {
                Some(Point {
                    x: viewport_coordinate(coordinates.next()?)?,
                    y: viewport_coordinate(coordinates.next()?)?,
                })
            };
            let start = point()?;
            let end = if is_drag { Some(point()?) } else { None };
            return coordinates
                .next()
                .is_none()
                .then_some(FormEdit::Mouse { start, end });
        }
    }

    if let Some(text) = edit.strip_prefix("Text=") {
        return Some(FormEdit::Input(PlatformInputEvent::Text(
            TextInputEvent::Commit { text: text.into() },
        )));
    }
    let (name, shift) = edit
        .strip_prefix("Shift+")
        .map_or((edit, false), |name| (name, true));
    let event = match name {
        "ArrowLeft" | "ArrowRight" => keyboard_press(name, shift).ok(),
        "Backspace" if !shift => keyboard_press(name, false).ok(),
        _ => None,
    }?;
    Some(FormEdit::Input(event))
}

fn mouse_event(action: PointerAction, point: Point) -> PlatformInputEvent {
    PlatformInputEvent::Pointer(PointerInputEvent {
        action,
        kind: PointerKind::Mouse,
        pointer_id: 1,
        position: PlatformPoint {
            x: point.x,
            y: point.y,
        },
        button: matches!(action, PointerAction::Down | PointerAction::Up)
            .then_some(PointerButton::Primary),
        buttons: PointerButtons::from_bits(if action == PointerAction::Up {
            0
        } else {
            PointerButtons::PRIMARY
        }),
        pressure: None,
        modifiers: ModifierState::default(),
    })
}

fn keyboard_press(name: &str, shift: bool) -> Result<PlatformInputEvent, Box<dyn Error>> {
    Ok(PlatformInputEvent::Keyboard(KeyboardInputEvent {
        state: KeyState::Pressed,
        physical_key: PhysicalKey::code(name)?,
        key: KeyValue::named(name)?,
        repeat: false,
        modifiers: ModifierState {
            shift,
            ..ModifierState::default()
        },
    }))
}

fn render_page(
    view: &mut View,
    (loaded, discovered): (usize, usize),
) -> Result<RenderedPage, Box<dyn Error>> {
    let frame = view.render(RenderOptions::default().viewport)?;
    Ok(RenderedPage {
        ppm: frame.framebuffer.to_ppm(),
        display_commands: frame.display_list.len(),
        loaded,
        discovered,
    })
}

fn load_page(
    view: &mut View,
    start: NavigationStart,
    transport: &mut NetworkTransport,
) -> Result<(usize, usize), Box<dyn Error>> {
    let viewport = RenderOptions::default().viewport;
    let mut load = DocumentLoad::default();
    let mut next = Some(NetworkJob::Document(start.into_parts().0));
    while let Some(job) = next {
        next = load.complete(view, transport.fetch(job), viewport)?;
    }
    Ok((load.loaded, load.discovered))
}

fn decode_png(kind: &str, input: &[u8], limits: ImageResourceLimits) -> Option<DecodedImage> {
    if kind != "image/png" {
        return None;
    }
    let pixel_limit = limits.max_pixels_per_resource.min(limits.max_total_pixels);
    let byte_limit = usize::try_from(pixel_limit.checked_mul(4)?).ok()?;
    let mut decoder = png::Decoder::new(Cursor::new(input));
    decoder.set_limits(png::Limits { bytes: byte_limit });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info().ok()?;
    let pixels = u64::from(header.width) * u64::from(header.height);
    if pixels == 0 || pixels > pixel_limit {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    if reader.info().animation_control.is_some() {
        return None;
    }
    let size = reader
        .output_buffer_size()
        .filter(|&size| size <= byte_limit)?;
    let mut decoded = vec![0; size];
    let output = reader.next_frame(&mut decoded).ok()?;
    reader.finish().ok()?;
    let pixels = decoded.get(..output.buffer_size())?;
    let colors = match output.color_type {
        png::ColorType::Grayscale => pixels.iter().map(|&g| Color::rgb(g, g, g)).collect(),
        png::ColorType::GrayscaleAlpha => pixels
            .chunks_exact(2)
            .map(|px| Color {
                r: px[0],
                g: px[0],
                b: px[0],
                a: px[1],
            })
            .collect(),
        png::ColorType::Rgb => pixels
            .chunks_exact(3)
            .map(|px| Color::rgb(px[0], px[1], px[2]))
            .collect(),
        png::ColorType::Rgba => pixels
            .chunks_exact(4)
            .map(|px| Color {
                r: px[0],
                g: px[1],
                b: px[2],
                a: px[3],
            })
            .collect(),
        png::ColorType::Indexed => return None,
    };
    DecodedImage::try_new(output.width, output.height, colors).ok()
}

#[cfg(test)]
mod tests {
    use super::{
        HttpNetwork, NetworkTransport, PageAction, agent, decode_png, form_edit, render_document,
    };
    use rarog_fetch::{
        CredentialsMode, FetchErrorKind, FetchLimits, FetchRequest, NetworkCapability, NetworkPoll,
    };
    use rarog_resources::ImageResourceLimits;
    use rarog_types::{Color, Point};
    use rarog_url::WebUrl;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    struct Reply {
        path: &'static str,
        status: &'static str,
        headers: &'static str,
        body: &'static [u8],
    }

    fn serve(replies: Vec<Reply>) -> (String, JoinHandle<Vec<String>>) {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let accept_deadline = Instant::now() + Duration::from_secs(15);
            replies
                .into_iter()
                .map(|reply| {
                    let mut stream = loop {
                        match server.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                assert!(
                                    Instant::now() < accept_deadline,
                                    "missing GET {}",
                                    reply.path
                                );
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(error) => panic!("fixture accept failed: {error}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    stream
                        .set_write_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut request = String::new();
                    let mut reader = BufReader::new((&stream).take(64 * 1024));
                    loop {
                        let mut line = String::new();
                        assert_ne!(
                            reader.read_line(&mut line).unwrap(),
                            0,
                            "missing end of request headers"
                        );
                        if line == "\r\n" {
                            break;
                        }
                        request.push_str(&line);
                    }
                    assert_eq!(
                        request.lines().next().unwrap(),
                        format!("GET {} HTTP/1.1", reply.path)
                    );
                    write!(
                        stream,
                        "HTTP/1.1 {}\r\n{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        reply.status,
                        reply.headers,
                        reply.body.len()
                    )
                    .unwrap();
                    stream.write_all(reply.body).unwrap();
                    request
                })
                .collect()
        });
        (url, worker)
    }

    // Two opaque sRGB pixels, blue and black.
    const IMAGE: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 123, 64, 232, 221, 0, 0, 0, 15, 73, 68, 65, 84, 120, 156, 99, 96, 96, 248, 207,
        192, 192, 0, 0, 4, 3, 1, 0, 181, 209, 237, 135, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96,
        130,
    ];

    #[test]
    fn loopback_navigation_fetches_assets_and_renders_pixels_without_following_redirects() {
        let (url, server) = serve(vec![
            Reply {
                path: "/index.html",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8\r\nSet-Cookie: fixture=public-probe",
                body: b"<link rel=stylesheet href=redirect.css><link rel=stylesheet href=style.css><div>Catalog</div><img src=sample.png>",
            },
            Reply {
                path: "/redirect.css",
                status: "302 Found",
                headers: "Content-Type: text/css\r\nLocation: /must-not-fetch.css",
                body: b"",
            },
            Reply {
                path: "/style.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"div { background: lime; width: 20px; height: 20px } img { width: 8px }",
            },
            Reply {
                path: "/sample.png",
                status: "200 OK",
                headers: "Content-Type: image/png",
                body: IMAGE,
            },
        ]);
        let page = render_document(
            &format!("{url}/index.html"),
            None,
            &mut NetworkTransport::with_agent(agent(None)).unwrap(),
        )
        .unwrap();
        assert_eq!((page.loaded, page.discovered), (2, 3));
        let pixels = page.ppm.splitn(4, |&byte| byte == b'\n').nth(3).unwrap();
        assert!(pixels.chunks_exact(3).any(|pixel| pixel == [0, 255, 0]));
        assert_eq!(
            pixels
                .chunks_exact(3)
                .filter(|pixel| *pixel == [0, 0, 255])
                .count(),
            16
        );
        for request in server.join().unwrap() {
            let request = request.to_ascii_lowercase();
            assert!(!request.contains("\r\ncookie:"));
            assert!(!request.contains("\r\nauthorization:"));
        }
    }

    #[test]
    fn loopback_link_navigation_renders_the_target_with_its_own_subresources() {
        let (url, server) = serve(vec![
            Reply {
                path: "/catalog/index.html",
                status: "200 OK",
                headers: "Content-Type: text/html",
                body: b"\xef\xbb\xbf<base href=/shop/><link rel=stylesheet href=old.css><a id=details href=item.html?sku=42#details>Details</a>",
            },
            Reply {
                path: "/shop/old.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"#details { background: red }",
            },
            Reply {
                path: "/shop/item.html?sku=42",
                status: "200 OK",
                headers: "Content-Type: text/html",
                body: b"<meta charset=utf-8><link rel=stylesheet href=item.css><p id=details>Cr\xc3\xa8me</p><img src=item.png>",
            },
            Reply {
                path: "/shop/item.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"p { background: lime; width: 20px; height: 20px } img { width: 8px }",
            },
            Reply {
                path: "/shop/item.png",
                status: "200 OK",
                headers: "Content-Type: image/png",
                body: IMAGE,
            },
        ]);
        let page = render_document(
            &format!("{url}/catalog/index.html"),
            Some(PageAction::FollowLink("details".into())),
            &mut NetworkTransport::with_agent(agent(None)).unwrap(),
        )
        .unwrap();
        assert_eq!((page.loaded, page.discovered), (2, 2));
        let pixels = page.ppm.splitn(4, |&byte| byte == b'\n').nth(3).unwrap();
        assert!(pixels.chunks_exact(3).any(|pixel| pixel == [0, 255, 0]));
        assert!(pixels.chunks_exact(3).any(|pixel| pixel == [0, 0, 255]));
        assert!(!pixels.chunks_exact(3).any(|pixel| pixel == [255, 0, 0]));
        assert_eq!(server.join().unwrap().len(), 5);
    }

    #[test]
    fn loopback_painted_link_navigation_uses_the_linked_stylesheet_geometry() {
        let (url, server) = serve(vec![
            Reply {
                path: "/index.html",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=page.css><a href=item.html><span>Details</span></a>",
            },
            Reply {
                path: "/page.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"body { margin: 0 } a { display:block; margin-left:60px; width:40px; height:24px; background:red }",
            },
            Reply {
                path: "/item.html",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=item.css><p>Item</p>",
            },
            Reply {
                path: "/item.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"p { width:20px; height:20px; background:lime }",
            },
        ]);
        let page = render_document(
            &format!("{url}/index.html"),
            Some(PageAction::ClickLink(Point { x: 82.0, y: 12.0 })),
            &mut NetworkTransport::with_agent(agent(None)).unwrap(),
        )
        .unwrap();
        assert_eq!((page.loaded, page.discovered), (1, 1));
        let pixels = page.ppm.splitn(4, |&byte| byte == b'\n').nth(3).unwrap();
        assert!(pixels.chunks_exact(3).any(|pixel| pixel == [0, 255, 0]));
        assert!(!pixels.chunks_exact(3).any(|pixel| pixel == [255, 0, 0]));
        assert_eq!(server.join().unwrap().len(), 4);
    }

    #[test]
    fn loopback_get_form_replaces_action_query_and_renders_results() {
        let (url, server) = serve(vec![
            Reply {
                path: "/catalog/index.html",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><base href=/shop/><link rel=stylesheet href=form.css><form action=results?old=1#items><input type=hidden name=scope value=catalog><input type=text id=term name=q required><button name=go value=search><span>Find</span></button></form>",
            },
            Reply {
                path: "/shop/form.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"body{margin:0} input[type=hidden]{display:none} input[type=text]{display:block;width:80px;height:20px;background:silver} button{display:block;width:80px;height:24px;background:red}",
            },
            Reply {
                path: "/shop/results?scope=catalog&q=A+B%2Bcaf%C3%A9%26%3F%7E%25%21&go=search",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=results.css><p>Results</p>",
            },
            Reply {
                path: "/shop/results.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"p{width:24px;height:24px;background:lime}",
            },
        ]);
        let page = render_document(
            &format!("{url}/catalog/index.html"),
            Some(PageAction::SubmitGetForm {
                field_id: "term".into(),
                text: "A B+café&?~%\r\n!".into(),
                point: Point { x: 30.0, y: 29.0 },
            }),
            &mut NetworkTransport::with_agent(agent(None)).unwrap(),
        )
        .unwrap();
        assert_eq!((page.loaded, page.discovered), (1, 1));
        let pixels = page.ppm.splitn(4, |&byte| byte == b'\n').nth(3).unwrap();
        assert!(pixels.chunks_exact(3).any(|pixel| pixel == [0, 255, 0]));
        assert!(!pixels.chunks_exact(3).any(|pixel| pixel == [255, 0, 0]));
        assert_eq!(server.join().unwrap().len(), 4);
    }

    #[test]
    fn loopback_edit_outputs_glyphs_and_caret_without_submitting() {
        let (url, server) = serve(vec![Reply {
            path: "/index.html",
            status: "200 OK",
            headers: "Content-Type: text/html; charset=utf-8",
            body: b"<!doctype html><style>body{margin:0} input{display:block;width:80px;height:20px;background:silver}</style><form action=results><input name=q><button>Find</button></form>",
        }]);
        let page = render_document(
            &format!("{url}/index.html"),
            Some(PageAction::EditText {
                text: "Edit".into(),
                point: Point { x: 10.0, y: 8.0 },
                edits: vec![form_edit("ArrowLeft").unwrap()],
                submit: false,
            }),
            &mut NetworkTransport::with_agent(agent(None)).unwrap(),
        )
        .unwrap();
        let mut ppm = page.ppm.splitn(4, |&byte| byte == b'\n');
        let dimensions = std::str::from_utf8(ppm.nth(1).unwrap()).unwrap();
        let width: usize = dimensions
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let pixels = ppm.nth(1).unwrap();
        let stride = width * 3;
        let field: Vec<_> = pixels
            .chunks_exact(stride)
            .take(20)
            .map(|row| &row[..80 * 3])
            .collect();
        let dark_count = |x: usize| {
            field
                .iter()
                .filter(|row| row[x * 3..x * 3 + 3] == [0, 0, 0])
                .count()
        };
        let caret = (0..80).find(|&x| dark_count(x) >= 14).unwrap();
        assert!(
            field
                .iter()
                .any(|row| row[..caret * 3].chunks_exact(3).any(|pixel| pixel[0] < 192))
        );
        assert!(field.iter().any(|row| {
            row[(caret + 1) * 3..]
                .chunks_exact(3)
                .any(|pixel| pixel[0] < 192)
        }));
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn loopback_enter_submits_the_focused_text_value() {
        let (url, server) = serve(vec![
            Reply {
                path: "/index.html",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=form.css><form action=results><input name=q value='find ' required><button type=reset>Reset</button><button name=go value=search>Find</button></form>",
            },
            Reply {
                path: "/form.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"body{margin:0} input{display:block;width:80px;height:20px;background:silver} button{display:block;width:80px;height:24px;background:red}",
            },
            Reply {
                path: "/results?q=find+snow+%26+%E9%9B%AA%21&go=search",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=results.css><p>Results</p>",
            },
            Reply {
                path: "/results.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"p{width:24px;height:24px;background:lime}",
            },
        ]);
        let page = render_document(
            &format!("{url}/index.html"),
            Some(PageAction::EditText {
                text: "snow & e\u{301}!".into(),
                point: Point { x: 10.0, y: 8.0 },
                edits: ["ArrowLeft", "Shift+ArrowLeft", "Text=雪"]
                    .map(|edit| form_edit(edit).unwrap())
                    .into(),
                submit: true,
            }),
            &mut NetworkTransport::with_agent(agent(None)).unwrap(),
        )
        .unwrap();
        assert_eq!((page.loaded, page.discovered), (1, 1));
        let pixels = page.ppm.splitn(4, |&byte| byte == b'\n').nth(3).unwrap();
        assert!(pixels.chunks_exact(3).any(|pixel| pixel == [0, 255, 0]));
        assert!(!pixels.chunks_exact(3).any(|pixel| pixel == [255, 0, 0]));
        assert_eq!(server.join().unwrap().len(), 4);
    }

    #[test]
    fn window_worker_retries_with_the_clicked_submitter_then_follows_a_link() {
        use super::{DocumentLoad, NetworkJob, keyboard_press, mouse_event, spawn_worker};
        use rarog_engine::{
            Engine, NavigationRequest, NavigationStartOutcome, RenderOptions, View, ViewOptions,
        };
        use rarog_platform::{PlatformInputEvent, PointerAction, TextInputEvent};
        use std::sync::mpsc::channel;

        const QUERY: &str = "/results?q=%C3%A9+%26+snow";
        const CLICK_QUERY: &str = "/results?q=%C3%A9+%26+snow&view=details";
        let (url, server) = serve(vec![
            Reply {
                path: "/index",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=/source.css><form action=/results><a href=/unexpected><input name=q></a><button>Find</button><button name=view value=details>Find details</button></form>",
            },
            Reply {
                path: "/source.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"body{margin:0} input{display:block;width:120px;height:20px;background:silver} button{display:block;height:24px;background:red}",
            },
            Reply {
                path: QUERY,
                status: "302 Found",
                headers: "Location: https://outside.example.test/unsupported\r\nContent-Type: text/html; charset=utf-8",
                body: b"",
            },
            Reply {
                path: CLICK_QUERY,
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=/destination.css><p>Results</p><a href=details>Next</a>",
            },
            Reply {
                path: "/destination.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"body,p{margin:0} p{width:24px;height:24px;background:lime} a{display:block;width:60px;height:20px;background:blue}",
            },
            Reply {
                path: "/details",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><style>p{width:24px;height:24px;background:fuchsia}</style><p>Details</p>",
            },
        ]);
        let (replies, receiver) = channel();
        let jobs = spawn_worker(
            || NetworkTransport::with_agent(agent(None)),
            move |reply| replies.send(reply).is_ok(),
        )
        .unwrap();
        let viewport = RenderOptions::default().viewport;
        let mut loader = DocumentLoad::default();
        let mut drive = |view: &mut View, first: NetworkJob| {
            let mut next = Some(first);
            while let Some(job) = next {
                jobs.try_send(job).unwrap();
                let reply = receiver
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap();
                next = loader.complete(view, reply, viewport)?;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let NavigationStartOutcome::Started(start) = view
            .begin_navigation(NavigationRequest::new(format!("{url}/index")))
            .unwrap()
        else {
            panic!("expected initial document");
        };
        drive(&mut view, NetworkJob::Document(start.into_parts().0)).unwrap();
        let source = view.render(viewport).unwrap().framebuffer.stable_hash64();
        let point = Point { x: 8.0, y: 8.0 };
        assert_eq!(
            view.handle_document_input(&mouse_event(PointerAction::Down, point))
                .unwrap(),
            None
        );
        assert_eq!(
            view.handle_document_input(&mouse_event(PointerAction::Up, point))
                .unwrap(),
            None
        );
        assert!(view.pending_navigation().is_none());
        assert_eq!(
            view.handle_document_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
                text: "é & snow".into(),
            }))
            .unwrap(),
            None
        );
        assert_eq!(view.focused_form_text_value(), Some("é & snow"));
        let edited = view.render(viewport).unwrap().framebuffer.stable_hash64();
        assert_ne!(edited, source);
        let enter = keyboard_press("Enter", false).unwrap();
        let Some(NavigationStartOutcome::Started(start)) =
            view.handle_document_input(&enter).unwrap()
        else {
            panic!("expected Enter submission");
        };
        assert!(drive(&mut view, NetworkJob::Document(start.into_parts().0)).is_err());
        assert_eq!(view.focused_form_text_value(), Some("é & snow"));
        assert_eq!(
            view.render(viewport).unwrap().framebuffer.stable_hash64(),
            edited
        );

        let button = Point { x: 8.0, y: 52.0 };
        assert_eq!(
            view.handle_document_input(&mouse_event(PointerAction::Down, button))
                .unwrap(),
            None
        );
        let Some(NavigationStartOutcome::Started(start)) = view
            .handle_document_input(&mouse_event(PointerAction::Up, button))
            .unwrap()
        else {
            panic!("expected a submission from the selected button");
        };
        drive(&mut view, NetworkJob::Document(start.into_parts().0)).unwrap();
        let final_frame = view.render(viewport).unwrap();
        let rgba = final_frame.framebuffer.to_rgba8();
        assert!(rgba.chunks_exact(4).any(|pixel| pixel == [0, 255, 0, 255]));
        assert!(!rgba.chunks_exact(4).any(|pixel| pixel == [255, 0, 0, 255]));
        let link = Point { x: 8.0, y: 32.0 };
        assert_eq!(
            view.handle_document_input(&mouse_event(PointerAction::Down, link))
                .unwrap(),
            None
        );
        let Some(NavigationStartOutcome::Started(start)) = view
            .handle_document_input(&mouse_event(PointerAction::Up, link))
            .unwrap()
        else {
            panic!("expected link navigation");
        };
        drive(&mut view, NetworkJob::Document(start.into_parts().0)).unwrap();
        let rgba = view.render(viewport).unwrap().framebuffer.to_rgba8();
        assert!(
            rgba.chunks_exact(4)
                .any(|pixel| pixel == [255, 0, 255, 255])
        );
        assert!(!rgba.chunks_exact(4).any(|pixel| pixel == [0, 255, 0, 255]));
        assert_eq!(server.join().unwrap().len(), 6);
    }

    #[test]
    fn window_worker_navigates_a_form_and_link_using_only_the_keyboard() {
        use super::{DocumentLoad, NetworkJob, keyboard_press, spawn_worker};
        use rarog_engine::{Engine, NavigationRequest, NavigationStartOutcome, View, ViewOptions};
        use rarog_platform::{PlatformInputEvent, TextInputEvent};
        use rarog_types::Size;
        use std::sync::mpsc::channel;

        let (url, server) = serve(vec![
            Reply {
                path: "/index",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><style>body{margin:0} a,input,button{display:block;width:120px;height:20px;background:silver}</style><a href=/info>Details</a><a tabindex=-1 href=/unexpected>Skip</a><a inert href=/unexpected>Inert</a><form action=/results><input name=q required><button disabled>Disabled</button><button name=view value=details>Find</button></form>",
            },
            Reply {
                path: "/results?q=%C3%A9+snow&view=details",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><style>a{display:block;width:120px;height:20px;background:lime}</style><a href=/details>Next</a>",
            },
            Reply {
                path: "/details",
                status: "302 Found",
                headers: "Location: pages/details.html#facts",
                body: b"",
            },
            Reply {
                path: "/pages/details.html",
                status: "200 OK",
                headers: "Content-Type: text/html; charset=utf-8",
                body: b"<!doctype html><link rel=stylesheet href=page.css><p>Details</p>",
            },
            Reply {
                path: "/pages/page.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: b"p{width:24px;height:24px;background:fuchsia}",
            },
        ]);
        let (deliver, receiver) = channel();
        let jobs = spawn_worker(
            || NetworkTransport::with_agent(agent(None)),
            move |reply| deliver.send(reply).is_ok(),
        )
        .unwrap();
        let viewport = Size {
            width: 140.0,
            height: 95.0,
        };
        let mut loader = DocumentLoad::default();
        let mut drive = |view: &mut View, first| {
            let mut next = Some(first);
            while let Some(job) = next {
                jobs.try_send(job).unwrap();
                let reply = receiver
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap();
                next = loader.complete(view, reply, viewport).unwrap();
            }
        };
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let NavigationStartOutcome::Started(start) = view
            .begin_navigation(NavigationRequest::new(format!("{url}/index")))
            .unwrap()
        else {
            panic!("expected initial navigation");
        };
        drive(&mut view, NetworkJob::Document(start.into_parts().0));
        let source = view.render(viewport).unwrap().framebuffer.stable_hash64();
        let tab = keyboard_press("Tab", false).unwrap();
        let back = keyboard_press("Tab", true).unwrap();
        let enter = keyboard_press("Enter", false).unwrap();
        assert_eq!(view.handle_document_input(&tab).unwrap(), None);
        let focused = view.render(viewport).unwrap().framebuffer.to_rgba8();
        assert_eq!(&focused[..4], &[0, 0, 0, 255]);
        assert_eq!(&focused[4 * 141..4 * 142], &[255, 255, 255, 255]);
        assert_ne!(
            view.render(viewport).unwrap().framebuffer.stable_hash64(),
            source
        );
        assert_eq!(view.handle_document_input(&back).unwrap(), None);
        view.render(viewport).unwrap();
        assert!(view.root_scroll_offset().y > 0.0);
        assert_eq!(view.handle_document_input(&tab).unwrap(), None);
        view.render(viewport).unwrap();
        assert_eq!(view.root_scroll_offset().y, 0.0);

        assert_eq!(view.handle_document_input(&tab).unwrap(), None);
        assert_eq!(view.focused_form_text_value(), Some(""));
        view.handle_document_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
            text: "é snow".into(),
        }))
        .unwrap();
        assert_eq!(view.focused_form_text_value(), Some("é snow"));
        assert_eq!(view.handle_document_input(&tab).unwrap(), None);
        assert_eq!(view.focused_form_text_value(), None);
        view.render(viewport).unwrap();
        assert!(view.root_scroll_offset().y > 0.0);
        let Some(NavigationStartOutcome::Started(start)) =
            view.handle_document_input(&enter).unwrap()
        else {
            panic!("expected keyboard submission from the enabled button");
        };
        drive(&mut view, NetworkJob::Document(start.into_parts().0));
        view.render(viewport).unwrap();
        assert_eq!(view.handle_document_input(&enter).unwrap(), None);
        assert_eq!(view.handle_document_input(&tab).unwrap(), None);
        let Some(NavigationStartOutcome::Started(start)) =
            view.handle_document_input(&enter).unwrap()
        else {
            panic!("expected keyboard activation of the result link");
        };
        drive(&mut view, NetworkJob::Document(start.into_parts().0));
        assert_eq!(
            view.document_url().unwrap().as_str(),
            format!("{url}/pages/details.html#facts")
        );
        let frame = view.render(viewport).unwrap().framebuffer.to_rgba8();
        assert!(
            frame
                .chunks_exact(4)
                .any(|pixel| pixel == [255, 0, 255, 255])
        );
        assert_eq!(server.join().unwrap().len(), 5);
    }

    #[test]
    fn http_transport_omits_explicit_credentials_and_bounds_response_reads() {
        let (url, server) = serve(vec![
            Reply {
                path: "/small",
                status: "200 OK",
                headers: "Content-Type: text/plain",
                body: b"abcd",
            },
            Reply {
                path: "/large",
                status: "200 OK",
                headers: "Content-Type: text/plain",
                body: b"abcde",
            },
        ]);
        let mut network = HttpNetwork::new(agent(None));
        let request = |path, credentials| {
            let url = WebUrl::parse(&format!("{url}{path}")).unwrap();
            let origin = url.origin().unwrap();
            let mut request = FetchRequest::try_new(
                url,
                origin,
                FetchLimits {
                    max_response_body_bytes: 4,
                    ..FetchLimits::default()
                },
            )
            .unwrap();
            request.set_credentials(credentials);
            request
                .headers_mut()
                .append("cookie", "fixture=public-probe")
                .unwrap();
            request
                .headers_mut()
                .append("authorization", "Qualification public-probe")
                .unwrap();
            request.into_network_request()
        };
        let cancelled = network
            .start(request("/cancelled", CredentialsMode::Omit))
            .unwrap();
        network.cancel(cancelled).unwrap();
        assert_eq!(
            network.poll(cancelled).unwrap_err().kind,
            FetchErrorKind::InvalidNetworkTicket
        );
        let ticket = network
            .start(request("/small", CredentialsMode::Omit))
            .unwrap();
        let NetworkPoll::Complete(response) = network.poll(ticket).unwrap() else {
            panic!("loopback response was not ready");
        };
        assert_eq!(response.body(), b"abcd");
        let ticket = network
            .start(request("/large", CredentialsMode::Include))
            .unwrap();
        assert_eq!(
            network.poll(ticket).unwrap_err().kind,
            FetchErrorKind::ResponseBodyLimitExceeded
        );

        let requests = server.join().unwrap();
        assert!(!requests[0].to_ascii_lowercase().contains("\r\ncookie:"));
        assert!(
            !requests[0]
                .to_ascii_lowercase()
                .contains("\r\nauthorization:")
        );
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("\r\ncookie: fixture=public-probe")
        );
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("\r\nauthorization: qualification public-probe")
        );
    }

    #[test]
    #[cfg(feature = "spidermonkey-qualification")]
    fn window_worker_runs_a_valid_deferred_script_only_when_enabled() {
        use super::{DocumentLoad, NetworkJob, NetworkReply, spawn_worker};
        use rarog_engine::{
            Engine, NavigationRequest, NavigationStartOutcome, RenderOptions, RequestDestination,
            ViewOptions,
        };
        use std::sync::mpsc::channel;

        let cases = [
            ("/default.html", None, "initial"),
            (
                "/class.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/click.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/live.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/input.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/input-fail.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/change.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/before.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            ("/invalid.html", Some("Content-Type: text/plain"), "initial"),
            (
                "/throw.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/callback-error.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
            (
                "/loaded.html",
                Some("Content-Type: text/javascript"),
                "ready",
            ),
            (
                "/enabled.html",
                Some("Content-Type: text/javascript; charset=utf-8"),
                "ready",
            ),
            ("/reference.html", None, "initial"),
            (
                "/submit.html",
                Some("Content-Type: text/javascript"),
                "initial",
            ),
        ];
        let mut replies = Vec::new();
        for (path, script_headers, _) in cases {
            replies.push(Reply {
                path,
                status: "200 OK",
                headers: "Content-Type: text/html\r\nSet-Cookie: fixture=public-probe",
                body: if path == "/input.html" {
                   include_bytes!("../../../examples/live-text/index.html")
                } else if path == "/submit.html" {
                    include_bytes!("../../../examples/submit/index.html")
                } else if path == "/change.html" {
                    br#"<!doctype html><html class=initial><meta charset=utf-8><title>Catalog &amp; Books</title><link rel=stylesheet href=style.css><script defer src=main.js></script><body style="margin:0"><form><input id=name name=q style="display:block;width:120px;height:24px;background:silver"></form>"#
                } else if matches!(path, "/input-fail.html" | "/before.html") {
                    br#"<!doctype html><html class=initial><meta charset=utf-8><title>Catalog &amp; Books</title><link rel=stylesheet href=style.css><script defer src=main.js></script><form><input type=password name=p id=secret><input id=fixed readonly name=x><input type=hidden id=token name=t><input id=name name=q value=A style="display:block;width:100px;height:24px;background:silver"></form><a href=/next style="display:block;background:red">Next</a>"#
                } else if path == "/live.html" {
                    include_bytes!("../../../examples/counter/index.html")
                } else if path == "/click.html" {
                    b"<!doctype html><html class=initial><meta charset=utf-8><title>Catalog &amp; Books</title><script defer src=main.js></script><link rel=stylesheet href=style.css><body style='margin:0'><button type=button id=go style='display:block;width:100px;height:24px;background:silver'>Go</button><p id=label>0</p><button id=off type=button disabled>Disabled</button><button id=send type=submit>Submit</button>"
                } else if path == "/reference.html" {
                    "<!doctype html><html class=initial><head><meta charset=utf-8><title> Catalog   &amp; Books </title><link rel=stylesheet href=style.css></head><body><p id=label class=updated>Книга!</p><span id=empty></span></body></html>".as_bytes()
                } else {
                    "<!doctype html><html class=initial><head><meta charset=utf-8><title> Catalog   &amp; Books </title><script defer src=main.js></script><link rel=stylesheet href=style.css></head><body><p id=label class=old>Книга</p><span id=empty></span></body></html>".as_bytes()
                },
            });
            replies.push(Reply {
                path: "/style.css",
                status: "200 OK",
                headers: "Content-Type: text/css",
                body: if path == "/input.html" {
                   include_bytes!("../../../examples/live-text/style.css")
                } else if path == "/submit.html" {
                    include_bytes!("../../../examples/submit/style.css")
                } else if path == "/live.html" {
                    include_bytes!("../../../examples/counter/style.css")
                } else { b"p { width:20px; height:20px } html.initial p { background:red } html.ready p { background:lime } html.initial p.updated { background:blue }" },
            });
            if let Some(headers) = script_headers {
                replies.push(Reply {
                    path: "/main.js",
                    status: "200 OK",
                    headers,
                    body: if path == "/input.html" {
                   include_bytes!("../../../examples/live-text/main.js")
                } else if path == "/submit.html" {
                    include_bytes!("../../../examples/submit/main.js")
                } else if path == "/change.html" {
                    br#"const field = document.getElementById("name");
                        let changes = 0;
                        function onEdit(e) {
                            if (e.type !== "change" || this !== field || e.target !== field ||
                                e.currentTarget !== field || e.cancelable || !e.bubbles) throw Error("event");
                            e.preventDefault();
                            if (e.defaultPrevented) throw Error("canceled");
                            document.title = ++changes + " " + field.value;
                            if (changes === 2) throw Error("discard");
                        }
                        field.addEventListener("input", onEdit);
                        field.addEventListener("change", onEdit);
                        field.removeEventListener("input", onEdit);"#
                } else if path == "/before.html" {
                    br#"const field = document.getElementById("name");
                        let attempts = 0, accepted = 0;
                        field.addEventListener("beforeinput", e => e.preventDefault(), {passive: true});
                        field.addEventListener("beforeinput", function(e) {
                            if (this !== field || e.target !== field || !e.cancelable ||
                                e.defaultPrevented || e.isComposing || e.type !== "beforeinput") throw Error("event");
                            const deletion = e.inputType === "deleteContentBackward" || e.inputType === "deleteContentForward";
                            if (deletion !== (e.data === null) || (!deletion && e.inputType !== "insertText")) throw Error("data");
                            document.title = ++attempts + " before " + field.value;
                            if (e.data === "! " || (deletion && field.value === "A")) {
                                e.preventDefault();
                                if (!e.defaultPrevented) throw Error("prevent");
                            }
                            if (e.data === "fail") throw Error("discard");
                        });
                        field.addEventListener("input", e => {
                            if (e.cancelable || e.defaultPrevented || document.title.indexOf("before") < 0) throw Error("order");
                            document.title = ++accepted + " " + e.inputType + " " + e.data + " " + field.value;
                        });
                        field.addEventListener("change", () => { document.title = "changed" });"#
                } else if path == "/input-fail.html" {
                    br#"const field = document.getElementById("name");
                        if (field.value !== "A" || field.textContent !== "" || document.getElementById("secret") ||
                            document.getElementById("fixed") || document.getElementById("token")) throw Error("projection");
                        let edits = 0;
                        field.addEventListener("input", function(e) {
                            e.preventDefault();
                            if (this !== field || e.target !== field || e.currentTarget !== field ||
                                e.type !== "input" || e.cancelable || e.defaultPrevented) throw Error("event");
                            document.title = ++edits + " " + field.value;
                            if (edits === 2) throw Error("discard");
                        });"#
                } else if path == "/live.html" {
                    include_bytes!("../../../examples/counter/main.js")
                    } else if path == "/click.html" {
                        br#"if (document.getElementById('off') || document.getElementById('send')) throw Error('unsupported button');
                            const go = document.getElementById('go');
                            const label = document.getElementById('label');
                            let clicks = 0;
                            go.addEventListener('click', function(e) {
                                if (e.target !== go || e.currentTarget !== this || e.type !== 'click') throw Error('target');
                                document.title = label.textContent = String(++clicks);
                                label.classList.toggle('updated');
                                if (clicks === 3) throw Error('rollback');
                            });"#
                    } else if path == "/throw.html" {
                        b"document.documentElement.classList.add('ready'); throw Error('abort');"
                    } else if path == "/class.html" {
                        br#"const label = document.getElementById('label');
                            const list = label.classList;
                            document.addEventListener('DOMContentLoaded', () => {
                                if (!list.replace('old', 'updated') || label.className !== 'updated') throw Error('class');
                                label.textContent += '!';
                            });"#
                    } else if path == "/callback-error.html" {
                        br#"document.documentElement.className = 'pending';
                            document.addEventListener('DOMContentLoaded', () => {
                                document.documentElement.className = 'ready';
                                document.title = 'discarded';
                                document.getElementById('label').classList.add('updated');
                                document.getElementById('label').textContent = 'discarded';
                                throw Error('abort');
                            });"#
                    } else if path == "/loaded.html" {
                        br#"document.addEventListener('DOMContentLoaded', () => {
                                const label = document.getElementById('label');
                                if (!label || label.textContent !== '\u041a\u043d\u0438\u0433\u0430' ||
                                    label !== document.getElementById('label') ||
                                    document.getElementById('missing') !== null) throw Error('lookup');
                                label.textContent = '\u041c\u0438\u0440';
                                document.getElementById('empty').textContent = 'Hello';
                                if (document.title !== 'Catalog & Books') throw Error('original');
                                document.title = '  \u041c\u0438\u0440\t  &   Books ';
                                if (document.title !== '\u041c\u0438\u0440 & Books') throw Error('updated');
                                document.documentElement.classList.replace('pending', 'ready');
                            });
                            document.documentElement.className = 'pending';"#
                    } else {
                        br#"const root = document.documentElement;
                            if (document.getElementById('label').textContent !== '\u041a\u043d\u0438\u0433\u0430') throw Error('stale');
                            if (!root.classList.contains('initial')) throw Error('initial class');
                            root.classList.remove('initial');
                            root.classList.add('ready');
                            if (root.className !== 'ready') throw Error('written class');"#
                    },
                });
            }
        }
        replies.push(Reply {
            path: "/done.html?name=%D0%AF+%26+A&mode=send",
            status: "200 OK",
            headers: "Content-Type: text/html",
            body: include_bytes!("../../../examples/submit/done.html"),
        });
        let (url, server) = serve(replies);
        let (deliver, receiver) = channel();
        let jobs = spawn_worker(
            || NetworkTransport::with_agent(agent(None)),
            move |reply| deliver.send(reply).is_ok(),
        )
        .unwrap();
        let exchange = |job| {
            jobs.try_send(job).unwrap();
            receiver
                .recv_timeout(Duration::from_secs(8))
                .unwrap()
                .unwrap()
        };
        let engine = Engine::builder().build().unwrap();
        let mut view = engine.create_view(ViewOptions::default()).unwrap();
        let viewport = RenderOptions::default().viewport;
        let js = super::SpiderMonkeyEngine::initialize().unwrap();
        let mut disabled = DocumentLoad::default();
        let mut enabled = DocumentLoad::with_deferred_script(&js).unwrap();
        let has_color =
            |rgba: &[u8], color: [u8; 4]| rgba.chunks_exact(4).any(|pixel| pixel == color);
        let mut original = None;
        let mut changed = None;
        let mut styled = None;
        for (path, script_headers, expected_class) in cases {
            let load = if script_headers.is_some() {
                &mut enabled
            } else {
                &mut disabled
            };
            let NavigationStartOutcome::Started(start) = view
                .begin_navigation(NavigationRequest::new(format!("{url}{path}")))
                .unwrap()
            else {
                panic!("expected document request");
            };
            let reply = exchange(NetworkJob::Document(start.into_parts().0));
            let style = load.complete(&mut view, reply, viewport).unwrap().unwrap();
            assert!(
                matches!(&style, NetworkJob::Subresource(resource) if resource.destination() == RequestDestination::Style)
            );
            assert!(
                !load
                    .script_runtime
                    .as_ref()
                    .is_some_and(|runtime| runtime.has_live_document())
            );
            let script = load.complete(&mut view, exchange(style), viewport).unwrap();
            assert_eq!(view.document_element_class(), Some("initial"));

            assert_eq!(script.is_some(), script_headers.is_some());
            if let Some(script) = script {
                assert!(
                    matches!(&script, NetworkJob::Subresource(resource) if resource.destination() == RequestDestination::Script)
                );
                let reply = exchange(script);
                assert!(matches!(
                    &reply,
                    NetworkReply::Subresource(_, RequestDestination::Script, Ok(_))
                ));
                assert!(load.complete(&mut view, reply, viewport).unwrap().is_none());
            }
            assert_eq!(view.document_element_class(), Some(expected_class));
            let frame = view.render(viewport).unwrap().framebuffer.to_rgba8();
            let expected_title = if path == "/submit.html" {
                "Form preview"
            } else if path == "/input.html" {
                "Live text"
            } else if path == "/live.html" {
                "Rarog counter"
            } else if path == "/loaded.html" {
                "Мир & Books"
            } else {
                "Catalog & Books"
            };
            assert_eq!(
                view.document_title().as_deref(),
                Some(expected_title),
                "{path}"
            );
            if path == "/submit.html" {
                use super::{keyboard_press, mouse_event};
                use rarog_platform::{PlatformInputEvent, PointerAction, TextInputEvent};
                let enter = keyboard_press("Enter", false).unwrap();
                let tab = keyboard_press("Tab", false).unwrap();
                load.handle_input(&mut view, &tab).unwrap();
                view.render(viewport).unwrap();
                assert!(load.handle_input(&mut view, &enter).unwrap().is_none());
                assert_eq!(view.document_title().as_deref(), Some("Form preview"));
                let commit = |text: &str| {
                    PlatformInputEvent::Text(TextInputEvent::Commit { text: text.into() })
                };
                load.handle_input(&mut view, &commit("Я")).unwrap();
                let unsubmitted = view.render(viewport).unwrap().framebuffer.stable_hash64();
                assert!(load.handle_input(&mut view, &enter).unwrap().is_none());
                assert_eq!(view.document_title().as_deref(), Some("Preview — Я"));
                assert_ne!(
                    view.render(viewport).unwrap().framebuffer.stable_hash64(),
                    unsubmitted
                );
                assert_eq!(view.focused_form_text_value(), Some("Я"));
                load.handle_input(&mut view, &commit(" & A")).unwrap();
                let pixels = view.render(viewport).unwrap().framebuffer.to_rgba8();
                let button_point = |color: [u8; 4]| {
                    let offset = pixels
                        .chunks_exact(4)
                        .position(|pixel| pixel == color)
                        .unwrap();
                    let width = viewport.width as usize;
                    Point {
                        x: (offset % width + 4) as f32,
                        y: (offset / width + 4) as f32,
                    }
                };
                let preview = button_point([37, 54, 110, 255]);
                for action in [PointerAction::Down, PointerAction::Up] {
                    assert!(
                        load.handle_input(&mut view, &mouse_event(action, preview))
                            .unwrap()
                            .is_none()
                    );
                }
                assert!(view.pending_navigation().is_none());
                assert_eq!(view.document_title().as_deref(), Some("Preview — Я & A"));
                view.render(viewport).unwrap();
                let send = button_point([255, 206, 99, 255]);
                load.handle_input(&mut view, &mouse_event(PointerAction::Down, send))
                    .unwrap();
                let Some(NavigationStartOutcome::Started(start)) = load
                    .handle_input(&mut view, &mouse_event(PointerAction::Up, send))
                    .unwrap()
                else {
                    panic!("expected uncanceled submission")
                };
                let reply = exchange(NetworkJob::Document(start.into_parts().0));
                assert!(load.complete(&mut view, reply, viewport).unwrap().is_none());
                assert_eq!(view.document_title().as_deref(), Some("Form received"));
                assert!(!load.script_runtime.as_ref().unwrap().has_live_document());
                assert_ne!(
                    view.render(viewport).unwrap().framebuffer.stable_hash64(),
                    unsubmitted
                );
                continue;
            }
            if path == "/change.html" {
                use rarog_platform::{
                    PlatformInputEvent::Text,
                    PointerAction::{Down, Up},
                    TextInputEvent,
                };
                let inside = Point { x: 90.0, y: 10.0 };
                let outside = Point { x: 160.0, y: 10.0 };
                let click = |view: &mut rarog_engine::View, load: &mut DocumentLoad<'_>, point| {
                    for action in [Down, Up] {
                        load.handle_input(view, &super::mouse_event(action, point))
                            .unwrap();
                    }
                    view.render(viewport).unwrap();
                };
                click(&mut view, load, inside);
                assert_eq!(view.focused_form_text_value(), Some(""));
                let commit = Text(TextInputEvent::Commit { text: "Я".into() });
                load.handle_input(&mut view, &commit).unwrap();
                assert!(load.needs_input_frame(&view, &super::mouse_event(Down, outside)));
                view.render(viewport).unwrap();
                click(&mut view, load, inside);
                assert_eq!(view.focused_form_text_value(), Some("Я"));
                assert_eq!(view.document_title().as_deref(), Some(expected_title));
                click(&mut view, load, outside);
                assert_eq!(view.focused_form_text_value(), None);
                assert_eq!(view.document_title().as_deref(), Some("1 Я"));
                click(&mut view, load, outside);
                click(&mut view, load, inside);
                click(&mut view, load, outside);
                click(&mut view, load, inside);
                load.handle_input(&mut view, &commit).unwrap();
                view.render(viewport).unwrap();
                let error = load
                    .handle_input(&mut view, &super::mouse_event(Down, outside))
                    .unwrap_err();
                assert_eq!(
                    error.kind(),
                    rarog_engine::NavigationErrorKind::DocumentScriptFailed
                );
                assert_eq!(view.document_title().as_deref(), Some("1 Я"));
                assert!(!load.script_runtime.as_ref().unwrap().has_live_document());
                click(&mut view, load, inside);
                assert_eq!(view.focused_form_text_value(), Some("ЯЯ"));
                continue;
            }
            if matches!(path, "/input.html" | "/input-fail.html" | "/before.html") {
                use rarog_platform::{PlatformInputEvent::Text, TextInputEvent};
                let commit = |text: &str| Text(TextInputEvent::Commit { text: text.into() });
                let back = super::keyboard_press("Backspace", false).unwrap();
                load.handle_input(&mut view, &super::keyboard_press("Tab", false).unwrap())
                    .unwrap();
                view.render(viewport).unwrap();
                assert!(load.script_runtime.as_ref().unwrap().has_live_document());
                if path == "/before.html" {
                    let tab = super::keyboard_press("Tab", false).unwrap();
                    let select = super::keyboard_press("ArrowLeft", true).unwrap();
                    let send =
                        |view: &mut rarog_engine::View,
                         load: &mut DocumentLoad<'_>,
                         event: &rarog_platform::PlatformInputEvent| {
                            load.handle_input(view, event).unwrap();
                            view.render(viewport).unwrap().framebuffer.to_rgba8()
                        };
                    let delete = super::keyboard_press("Delete", false).unwrap();
                    send(&mut view, load, &delete);
                    let selected = send(&mut view, load, &select);
                    for (event, title) in [
                        (&commit(&"x".repeat(1025)), "Catalog & Books"),
                        (&commit("\r\n"), "Catalog & Books"),
                        (&commit("! "), "1 before A"),
                        (&back, "2 before A"),
                        (&delete, "3 before A"),
                    ] {
                        assert!(send(&mut view, load, event) == selected);
                        assert_eq!(view.document_title().as_deref(), Some(title));
                        assert_eq!(view.focused_form_text_value(), Some("A"));
                    }
                    send(&mut view, load, &tab);
                    assert_eq!(view.focused_form_text_value(), None);
                    assert_eq!(view.document_title().as_deref(), Some("3 before A"));
                    send(&mut view, load, &tab);
                    send(&mut view, load, &select);
                    send(&mut view, load, &commit("! "));
                    send(&mut view, load, &commit("Я\r\n😀"));
                    assert_eq!(view.focused_form_text_value(), Some("Я😀"));
                    assert_eq!(
                        view.document_title().as_deref(),
                        Some("1 insertText Я😀 Я😀")
                    );
                    send(&mut view, load, &back);
                    assert_eq!(view.focused_form_text_value(), Some("Я"));
                    assert_eq!(
                        view.document_title().as_deref(),
                        Some("2 deleteContentBackward null Я")
                    );
                    send(&mut view, load, &commit("e\u{301}"));
                    send(
                        &mut view,
                        load,
                        &super::keyboard_press("ArrowLeft", false).unwrap(),
                    );
                    send(&mut view, load, &delete);
                    assert_eq!(view.focused_form_text_value(), Some("Я"));
                    assert_eq!(
                        view.document_title().as_deref(),
                        Some("4 deleteContentForward null Я")
                    );
                    let error = load.handle_input(&mut view, &commit("fail")).unwrap_err();
                    assert_eq!(
                        error.kind(),
                        rarog_engine::NavigationErrorKind::DocumentScriptFailed
                    );
                    assert_eq!(view.focused_form_text_value(), Some("Я"));
                    assert_eq!(
                        view.document_title().as_deref(),
                        Some("4 deleteContentForward null Я")
                    );
                    assert!(!load.script_runtime.as_ref().unwrap().has_live_document());
                } else if path == "/input-fail.html" {
                    for event in [
                        Text(TextInputEvent::CompositionStart),
                        Text(TextInputEvent::CompositionEnd {
                            text: String::new(),
                        }),
                        super::keyboard_press("ArrowLeft", false).unwrap(),
                        super::keyboard_press("ArrowRight", false).unwrap(),
                        commit("\r\n"),
                        commit(&"x".repeat(1025)),
                    ] {
                        load.handle_input(&mut view, &event).unwrap();
                    }
                    assert_eq!(view.document_title().as_deref(), Some(expected_title));
                    load.handle_input(&mut view, &commit("Я")).unwrap();
                    assert_eq!(view.document_title().as_deref(), Some("1 AЯ"));
                    view.render(viewport).unwrap();
                    let error = load.handle_input(&mut view, &back).unwrap_err();
                    assert_eq!(
                        error.kind(),
                        rarog_engine::NavigationErrorKind::DocumentScriptFailed
                    );
                    assert_eq!(view.document_title().as_deref(), Some("1 AЯ"));
                    assert_eq!(view.focused_form_text_value(), Some("A"));
                    assert!(!load.script_runtime.as_ref().unwrap().has_live_document());
                } else {
                    for (event, name) in [
                        (commit("Ю"), "Ю"),
                        (commit("á"), "Юá"),
                        (commit("😀"), "Юá😀"),
                        (super::keyboard_press("ArrowLeft", true).unwrap(), "Юá😀"),
                        (commit("Я"), "ЮáЯ"),
                        (back.clone(), "Юá"),
                        (back.clone(), "Ю"),
                        (back, ""),
                    ] {
                        load.handle_input(&mut view, &event).unwrap();
                        assert!(load.needs_input_frame(&view, &event));
                        let pixels = view.render(viewport).unwrap().framebuffer.to_rgba8();
                        assert_eq!(view.focused_form_text_value(), Some(name));
                        assert_eq!(
                            view.document_title().unwrap(),
                            if name.is_empty() {
                                "Live text".into()
                            } else {
                                format!("Live text — {name}")
                            }
                        );
                        assert_eq!(has_color(&pixels, [255, 206, 99, 255]), !name.is_empty());
                    }
                    let tab = super::keyboard_press("Tab", false).unwrap();
                    let previous = super::keyboard_press("Tab", true).unwrap();
                    for (event, title) in [
                        (&commit("A1"), "Live text — digits blocked"),
                        (&tab, "Live text — digits blocked"),
                        (&previous, "Live text — digits blocked"),
                        (&commit("Мир"), "Live text — Мир"),
                        (&tab, "Change 1 — Мир"),
                        (&previous, "Change 1 — Мир"),
                        (&tab, "Change 1 — Мир"),
                        (&previous, "Change 1 — Мир"),
                        (&commit("!"), "Live text — Мир!"),
                        (&previous, "Change 2 — Мир!"),
                    ] {
                        load.handle_input(&mut view, event).unwrap();
                        let pixels = view.render(viewport).unwrap().framebuffer.to_rgba8();
                        assert_eq!(view.document_title().as_deref(), Some(title));
                        assert_eq!(
                            has_color(&pixels, [37, 54, 110, 255]),
                            title.starts_with("Change")
                        );
                    }
                    load.handle_input(&mut view, &tab).unwrap();
                    view.render(viewport).unwrap();
                    load.handle_input(&mut view, &commit("?")).unwrap();
                    view.render(viewport).unwrap();
                    assert_eq!(view.focused_form_text_value(), Some("Мир!?"));
                    let _pending = view
                        .begin_navigation(NavigationRequest::new(format!("{url}/next.html")))
                        .unwrap();
                    load.handle_input(&mut view, &tab).unwrap();
                    assert_eq!(view.focused_form_text_value(), None);
                    assert_eq!(view.document_title().as_deref(), Some("Live text — Мир!?"));
                }
                continue;
            }
            if path == "/live.html" {
                for (key, title) in [
                    ("Tab", "Rarog counter"),
                    ("Enter", "Rarog counter — 1"),
                    ("Enter", "Rarog counter — 2"),
                    ("Tab", "Rarog counter — 2"),
                    ("Enter", "Rarog counter — 0"),
                ] {
                    load.handle_input(&mut view, &super::keyboard_press(key, false).unwrap())
                        .unwrap();
                    let pixels = view.render(viewport).unwrap().framebuffer.to_rgba8();
                    assert_eq!(view.document_title().as_deref(), Some(title));
                    assert_eq!(
                        has_color(&pixels, [255, 206, 99, 255]),
                        title.ends_with('1') || title.ends_with('2')
                    );
                }
                use rarog_platform::{KeyState, PlatformInputEvent};
                let PlatformInputEvent::Keyboard(mut space) =
                    super::keyboard_press("Space", false).unwrap()
                else {
                    unreachable!()
                };
                space.key = rarog_platform::KeyValue::character(" ").unwrap();
                load.handle_input(&mut view, &super::keyboard_press("Tab", false).unwrap())
                    .unwrap();
                view.render(viewport).unwrap();
                for (state, repeat, count) in [
                    (KeyState::Released, false, 0),
                    (KeyState::Pressed, false, 0),
                    (KeyState::Pressed, true, 0),
                    (KeyState::Released, false, 1),
                    (KeyState::Released, false, 1),
                ] {
                    space.state = state;
                    space.repeat = repeat;
                    load.handle_input(&mut view, &PlatformInputEvent::Keyboard(space.clone()))
                        .unwrap();
                    let pixels = view.render(viewport).unwrap().framebuffer.to_rgba8();
                    assert_eq!(
                        view.document_title().unwrap(),
                        format!("Rarog counter — {count}")
                    );
                    assert_eq!(has_color(&pixels, [255, 206, 99, 255]), count == 1);
                }
                assert!(load.script_runtime.as_ref().unwrap().has_live_document());
                continue;
            }
            if path == "/click.html" {
                use super::{keyboard_press, mouse_event};
                use rarog_platform::PointerAction;
                let point = Point { x: 8.0, y: 8.0 };
                for action in [
                    PointerAction::Down,
                    PointerAction::Cancel,
                    PointerAction::Up,
                ] {
                    load.handle_input(&mut view, &mouse_event(action, point))
                        .unwrap();
                }
                assert_eq!(view.document_title().as_deref(), Some("Catalog & Books"));
                for action in [PointerAction::Down, PointerAction::Up] {
                    assert!(
                        load.handle_input(&mut view, &mouse_event(action, point))
                            .unwrap()
                            .is_none()
                    );
                }
                assert_eq!(view.document_title().as_deref(), Some("1"));
                let first = view.render(viewport).unwrap().framebuffer.to_rgba8();
                assert!(has_color(&first, [0, 0, 255, 255]));
                load.handle_input(&mut view, &keyboard_press("Tab", false).unwrap())
                    .unwrap();
                view.render(viewport).unwrap();
                let enter = keyboard_press("Enter", false).unwrap();
                load.handle_input(&mut view, &enter).unwrap();
                assert_eq!(view.document_title().as_deref(), Some("2"));
                let second = view.render(viewport).unwrap().framebuffer.to_rgba8();
                assert!(has_color(&second, [255, 0, 0, 255]));
                let error = load.handle_input(&mut view, &enter).unwrap_err();
                assert_eq!(
                    error.kind(),
                    rarog_engine::NavigationErrorKind::DocumentScriptFailed
                );
                assert_eq!(view.document_title().as_deref(), Some("2"));
                assert!(view.render(viewport).unwrap().framebuffer.to_rgba8() == second);
                assert!(view.pending_navigation().is_none());
                continue;
            }
            match path {
                "/class.html" => styled = Some(frame.clone()),
                "/reference.html" => assert!(
                    styled.as_ref() == Some(&frame),
                    "scripted frame differs from static HTML"
                ),
                "/default.html" => original = Some(frame.clone()),
                "/callback-error.html" => assert!(original.as_ref() == Some(&frame)),
                "/loaded.html" => changed = Some(frame.clone()),
                "/enabled.html" => assert!(changed.as_ref().is_some_and(|pixels| pixels != &frame)),
                _ => {}
            }
            let ran = expected_class == "ready";
            assert_eq!(has_color(&frame, [0, 255, 0, 255]), ran, "{path}");
            let blue = matches!(path, "/class.html" | "/reference.html");
            assert_eq!(has_color(&frame, [0, 0, 255, 255]), blue, "{path}");
            assert_eq!(has_color(&frame, [255, 0, 0, 255]), !ran && !blue, "{path}");
        }
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 44);
        for request in &requests {
            let request = request.to_ascii_lowercase();
            assert!(!request.contains("\r\ncookie:"));
            assert!(!request.contains("\r\nauthorization:"));
        }
    }

    #[test]
    fn png_decoder_enforces_pixel_budget_and_validates_the_complete_stream() {
        let limits = ImageResourceLimits {
            max_pixels_per_resource: 2,
            max_total_pixels: 2,
            ..ImageResourceLimits::default()
        };
        let image = decode_png("image/png", IMAGE, limits).unwrap();
        assert_eq!(image.pixels(), [Color::rgb(0, 0, 255), Color::BLACK]);
        assert!(
            decode_png(
                "image/png",
                IMAGE,
                ImageResourceLimits {
                    max_pixels_per_resource: 1,
                    ..limits
                }
            )
            .is_none()
        );
        assert!(decode_png("image/png", &IMAGE[..IMAGE.len() - 3], limits).is_none());
        assert!(decode_png("image/jpeg", IMAGE, limits).is_none());
    }
}
