use rarog_engine::{
    DocumentSubresourceError, Engine, EngineError, FormInputOutcome, HostPolicy,
    NavigationCancelOutcome, NavigationCompletion, NavigationErrorKind, NavigationId,
    NavigationProgress, NavigationRequest, NavigationStartOutcome, RequestDestination,
    ResourceBudget, ResourceRequest, View, ViewId, ViewOptions,
};
use rarog_fetch::{
    CredentialsMode, FetchError, FetchResponse, HeaderList, NetworkCapability, NetworkPoll,
    NetworkRequest, NetworkTicket,
};
use rarog_host::{HostControlPlane, HostLimits, NavigationContextCapability};
use rarog_paint::DisplayCommand;
use rarog_platform::{
    KeyState, KeyValue, KeyboardInputEvent, ModifierState, PhysicalKey, PlatformInputEvent,
    PlatformPoint, PointerAction, PointerButton, PointerButtons, PointerInputEvent, PointerKind,
    TextInputEvent,
};
use rarog_resources::{DecodedImage, ImageResourceLimits};
use rarog_script::{DocumentScriptRuntime, ScriptError, ScriptSource};
use rarog_types::{Color, Point, Size};
use rarog_url::WebUrl;
use std::collections::BTreeMap;
use std::num::NonZeroU64;

const URL: &str = "https://app.example.test/catalog/index.html";
const CSS_URL: &str = "https://app.example.test/assets/style.css";
const IMAGE_URL: &str = "https://app.example.test/assets/sample.png";
const VIEWPORT: Size = Size {
    width: 120.0,
    height: 100.0,
};
const HTML: &str = r#"<base href="/assets/">
    <link rel="stylesheet" href="style.css#sheet">
    <style>#title { color: red }</style>
    <div id="title">Catalog</div>
    <img src="sample.png">
    <img src="https://other.example.test/other.png">
    <img src="http://app.example.test/downgrade.png">
    <img src="https://alice@app.example.test/private.png">
    <img src="blocked.png">
    <link rel="stylesheet" href="signed.css" integrity="sha256-fixture">"#;

// Two opaque sRGB pixels, blue and black, encoded as PNG.
const IMAGE: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 123, 64, 232, 221, 0, 0, 0, 15, 73, 68, 65, 84, 120, 156, 99, 96, 96, 248, 207, 192, 192,
    0, 0, 4, 3, 1, 0, 181, 209, 237, 135, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[derive(Default)]
struct FixtureNetwork {
    requests: Vec<String>,
    pending: BTreeMap<NetworkTicket, FetchResponse>,
}

impl NetworkCapability for FixtureNetwork {
    fn start(&mut self, request: NetworkRequest) -> Result<NetworkTicket, FetchError> {
        assert_eq!(request.method().as_str(), "GET");
        assert!(request.headers().is_empty());
        let url = request.url().as_str();
        assert_eq!(
            request.credentials(),
            if url == URL {
                CredentialsMode::Include
            } else {
                CredentialsMode::Omit
            }
        );
        let (kind, body) = match url {
            URL => ("text/html; charset=utf-8", HTML.as_bytes()),
            CSS_URL => (
                "text/css",
                b"#title { color: blue; background: green } img { width: 10px }".as_slice(),
            ),
            IMAGE_URL => ("image/png", IMAGE),
            other => panic!("unexpected fixture request: {other}"),
        };
        assert!(body.len() <= request.max_response_body_bytes());
        self.requests.push(url.to_owned());
        let ticket = NetworkTicket::new(NonZeroU64::new(self.requests.len() as u64).unwrap());
        self.pending.insert(ticket, response(url, kind, body));
        Ok(ticket)
    }

    fn poll(&mut self, ticket: NetworkTicket) -> Result<NetworkPoll, FetchError> {
        Ok(NetworkPoll::Complete(self.pending.remove(&ticket).unwrap()))
    }

    fn cancel(&mut self, ticket: NetworkTicket) -> Result<(), FetchError> {
        self.pending.remove(&ticket);
        Ok(())
    }
}

struct FixturePolicy;

impl HostPolicy for FixturePolicy {
    fn allow_navigation(&self, _view: ViewId, request: &NavigationRequest) -> bool {
        !request
            .url
            .as_str()
            .split(['?', '#'])
            .next()
            .is_some_and(|path| path.ends_with("/denied.html"))
            && (!request.url.as_str().contains("/assets/details.html") || request.user_initiated)
    }

    fn allow_resource_request(&self, _view: ViewId, request: &ResourceRequest) -> bool {
        !request.url.as_str().ends_with("/blocked.png")
    }
}

fn response(url: &str, kind: &str, body: &[u8]) -> FetchResponse {
    let mut headers = HeaderList::default();
    headers.append("content-type", kind).unwrap();
    FetchResponse::try_new(
        Some(WebUrl::parse(url).unwrap()),
        200,
        headers,
        body.to_vec(),
        usize::MAX,
    )
    .unwrap()
}

fn navigate(view: &mut View, url: &str) -> (NavigationId, NetworkRequest) {
    let NavigationStartOutcome::Started(start) =
        view.begin_navigation(NavigationRequest::new(url)).unwrap()
    else {
        panic!("fixture navigation was blocked");
    };
    start.into_parts().0.into_parts()
}

fn commit_fixture(view: &mut View, html: &str) {
    let (navigation, _) = navigate(view, URL);
    assert!(matches!(
        view.complete_navigation(
            navigation,
            response(URL, "text/html; charset=utf-8", html.as_bytes())
        ),
        NavigationCompletion::Committed(_)
    ));
    view.render(VIEWPORT).unwrap();
}

#[test]
fn network_html_chooses_utf8_from_bom_http_or_an_early_meta_declaration() {
    let mut view = new_view(ResourceBudget::default());
    let options = rarog_engine::RenderOptions {
        viewport: VIEWPORT,
        background: Color::WHITE,
    };
    let expected = rarog_engine::render_html("<!doctype html><p>Привет</p>", options)
        .unwrap()
        .framebuffer
        .stable_hash64();
    let other = rarog_engine::render_html("<!doctype html><p>Рарог!</p>", options)
        .unwrap()
        .framebuffer
        .stable_hash64();
    assert_ne!(expected, other);
    for (media, prefix) in [
        ("text/html", "\u{feff}<!doctype html>"),
        (
            "text/html; charset=windows-1252",
            "\u{feff}<!doctype html><meta charset=windows-1252>",
        ),
        (
            "TEXT/HTML; note=\"a;b\"; charset=\"UTF-8\"",
            "<!doctype html><meta charset=windows-1252>",
        ),
        (
            "text/html; note=\"a; charset=windows-1252\"",
            "<!doctype html><meta charset=UTF8>",
        ),
        (
            "text/html",
            "<!doctype html><meta content='text/html; charset=unicode-1-1-utf-8' http-equiv=Content-Type>",
        ),
    ] {
        let (navigation, _) = navigate(&mut view, URL);
        let page = format!("{prefix}<html class='café'><p>Привет</p>");
        assert!(
            matches!(
                view.complete_navigation(navigation, response(URL, media, page.as_bytes())),
                NavigationCompletion::Committed(_)
            ),
            "{media} {prefix}"
        );
        assert_eq!(
            view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
            expected
        );
        assert_eq!(view.document_element_class(), Some("café"));
    }
}

#[test]
fn unsupported_or_invalid_html_encoding_keeps_the_rendered_document() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(&mut view, "<!doctype html><p>Keep this page</p>");
    let before = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    use NavigationErrorKind as Kind;
    for (media, body, expected) in [
        (
            "text/plain",
            &b"\xef\xbb\xbf<meta charset=utf-8>"[..],
            Kind::UnsupportedContentType,
        ),
        (
            "text/html; charset=windows-1252",
            b"<meta charset=utf-8>",
            Kind::UnsupportedEncoding,
        ),
        (
            "text/html; charset=utf-8; charset=windows-1252",
            b"<meta charset=utf-8>",
            Kind::UnsupportedEncoding,
        ),
        (
            "text/html; note=\"pretend; charset=utf-8\"",
            b"<p>ASCII is not a declaration</p>",
            Kind::UnsupportedEncoding,
        ),
        (
            "text/html",
            b"<meta charset=windows-1252><meta charset=utf-8>",
            Kind::UnsupportedEncoding,
        ),
        (
            "text/html",
            b"<!-- <meta charset=utf-8> -->",
            Kind::UnsupportedEncoding,
        ),
        (
            "text/html",
            b"<meta content='text/html; charset=utf-8'>",
            Kind::UnsupportedEncoding,
        ),
        (
            "text/html; charset=utf-8",
            b"\xfe\xff<p>UTF-16 marker</p>",
            Kind::UnsupportedEncoding,
        ),
        (
            "text/html",
            b"<meta charset=utf-8><p>\xff</p>",
            Kind::InvalidDocumentEncoding,
        ),
        (
            "text/html",
            b"\xef\xbb\xbf<p>\xff</p>",
            Kind::InvalidDocumentEncoding,
        ),
    ] {
        let (navigation, _) = navigate(&mut view, URL);
        let NavigationCompletion::Failed(error) =
            view.complete_navigation(navigation, response(URL, media, body))
        else {
            panic!("expected encoding rejection for {media} and {body:?}");
        };
        assert_eq!(error.kind(), expected);
        assert_eq!(
            view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
            before
        );
        assert!(view.pending_navigation().is_none());
    }
}

fn redirect(url: &str, status: u16, locations: &[&str]) -> FetchResponse {
    let mut headers = HeaderList::default();
    for &location in locations {
        headers.append("location", location).unwrap();
    }
    FetchResponse::try_new(
        Some(WebUrl::parse(url).unwrap()),
        status,
        headers,
        Vec::new(),
        1,
    )
    .unwrap()
}

#[test]
fn redirect_keeps_the_navigation_and_distinguishes_stale_exchanges() {
    let mut view = new_view(ResourceBudget::default());
    let NavigationStartOutcome::Started(start) = view
        .begin_navigation(
            NavigationRequest::new(format!("{URL}#section")).with_user_initiated(true),
        )
        .unwrap()
    else {
        panic!("expected a navigation transaction");
    };
    let first = start.transport().exchange();
    let NavigationProgress::Follow(next) =
        view.complete_navigation_exchange(first, redirect(URL, 302, &["../assets/details.html"]))
    else {
        panic!("expected an authorized redirect");
    };
    let target = "https://app.example.test/assets/details.html";
    assert_eq!(next.request().url().as_str(), target);
    assert_eq!(next.request().method().as_str(), "GET");
    assert_eq!(next.navigation(), start.transport().navigation());
    assert_ne!(next.exchange(), first);
    assert_eq!(
        view.cancel_navigation_exchange(first),
        NavigationCancelOutcome::Stale
    );
    assert_eq!(
        view.complete_navigation_exchange(first, response(URL, "text/html; charset=utf-8", b"old")),
        NavigationProgress::Complete(NavigationCompletion::Stale)
    );
    assert_eq!(
        view.complete_navigation(
            next.navigation(),
            response(target, "text/html; charset=utf-8", b"old API")
        ),
        NavigationCompletion::Stale
    );
    let NavigationProgress::Complete(NavigationCompletion::Committed(commit)) = view
        .complete_navigation_exchange(
            next.exchange(),
            response(
                target,
                "text/html; charset=utf-8",
                b"<title>New document</title>",
            ),
        )
    else {
        panic!("expected the current exchange to commit");
    };
    assert_eq!(commit.url().as_str(), format!("{target}#section"));
    assert_eq!(view.document_url(), Some(commit.url()));
}

#[test]
fn rejected_redirects_leave_the_committed_document_available() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(&mut view, "<!doctype html><p>Keep this page</p>");
    let before = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    use NavigationErrorKind as Kind;
    for (response_url, status, locations, expected) in [
        (URL, 302, &[][..], Kind::InvalidRedirectLocation),
        (
            URL,
            301,
            &["next.html", "other.html"],
            Kind::InvalidRedirectLocation,
        ),
        (
            URL,
            302,
            &["https://outside.example.test/next"],
            Kind::RedirectBlocked,
        ),
        (
            URL,
            303,
            &["https://app.example.test:8443/next"],
            Kind::RedirectBlocked,
        ),
        (
            URL,
            307,
            &["https://user@app.example.test/next"],
            Kind::RedirectBlocked,
        ),
        (URL, 308, &["/assets/details.html"], Kind::RedirectBlocked),
        (URL, 302, &["#same-transport"], Kind::RedirectLoop),
        (URL, 304, &["next.html"], Kind::RedirectUnsupported),
        (
            "https://app.example.test/wrong",
            302,
            &["next.html"],
            Kind::UnexpectedResponseUrl,
        ),
    ] {
        let NavigationStartOutcome::Started(start) =
            view.begin_navigation(NavigationRequest::new(URL)).unwrap()
        else {
            panic!("expected a navigation transaction");
        };
        let NavigationProgress::Complete(NavigationCompletion::Failed(error)) = view
            .complete_navigation_exchange(
                start.transport().exchange(),
                redirect(response_url, status, locations),
            )
        else {
            panic!("expected redirect rejection");
        };
        assert_eq!(error.kind(), expected);
        assert_eq!(view.document_url().unwrap().as_str(), URL);
        assert_eq!(
            view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
            before
        );
        assert!(view.pending_navigation().is_none());
    }
}

#[test]
fn redirects_detect_a_cycle_and_cap_a_chain_of_distinct_urls() {
    let mut view = new_view(ResourceBudget::default());
    for (max_hops, final_location, expected) in [
        (1, URL, NavigationErrorKind::RedirectLoop),
        (20, "final.html", NavigationErrorKind::RedirectLimitExceeded),
    ] {
        let NavigationStartOutcome::Started(start) =
            view.begin_navigation(NavigationRequest::new(URL)).unwrap()
        else {
            panic!("expected a navigation transaction");
        };
        let mut current = start.into_parts().0;
        for index in 0..max_hops {
            let NavigationProgress::Follow(next) = view.complete_navigation_exchange(
                current.exchange(),
                redirect(
                    current.request().url().as_str(),
                    308,
                    &[&format!("step-{index}.html")],
                ),
            ) else {
                panic!("redirect {index} should remain eligible");
            };
            current = next;
        }
        let NavigationProgress::Complete(NavigationCompletion::Failed(error)) = view
            .complete_navigation_exchange(
                current.exchange(),
                redirect(current.request().url().as_str(), 302, &[final_location]),
            )
        else {
            panic!("expected a repeated or over-limit redirect to fail");
        };
        assert_eq!(error.kind(), expected);
        assert!(view.pending_navigation().is_none());
    }
}

#[test]
fn named_link_navigation_resolves_the_document_base_and_applies_host_policy() {
    let mut view = new_view(ResourceBudget::default());
    assert!(
        view.begin_named_link_navigation("details")
            .unwrap()
            .is_none()
    );
    commit_fixture(
        &mut view,
        r#"<base href="/assets/" target="_blank">
            <a id="details" target="_self" href="details.html?lang=en#facts">Details</a>
            <a id="denied" target="_self" href="denied.html">Denied</a>
            <a id="new-window" href="details.html">New window</a>"#,
    );
    let (previous, _) = navigate(&mut view, URL);
    assert!(
        view.begin_named_link_navigation("new-window")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        view.begin_named_link_navigation("denied").unwrap(),
        Some(NavigationStartOutcome::Blocked)
    );
    assert_eq!(view.pending_navigation(), Some(previous));

    let Some(NavigationStartOutcome::Started(start)) =
        view.begin_named_link_navigation("details").unwrap()
    else {
        panic!("expected user-initiated same-origin navigation");
    };
    let (transport, superseded) = start.into_parts();
    assert_eq!(superseded, Some(previous));
    let (id, request) = transport.into_parts();
    assert_eq!(
        request.url().as_str(),
        "https://app.example.test/assets/details.html?lang=en"
    );
    let NavigationCompletion::Committed(commit) = view.complete_navigation(
        id,
        response(
            request.url().as_str(),
            "text/html; charset=utf-8",
            b"<p>Details</p>",
        ),
    ) else {
        panic!("link navigation did not commit");
    };
    assert_eq!(commit.url().fragment(), Some("facts"));
    assert!(
        view.begin_named_link_navigation("details")
            .unwrap()
            .is_none()
    );
}

#[test]
fn named_link_navigation_leaves_unsupported_targets_unstarted() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        r##"<a id="cross" href="https://other.example.test/">Cross-origin</a>
            <a id="downgrade" href="http://app.example.test/">Downgrade</a>
            <a id="credentials" href="https://fixture@app.example.test/details.html">Credentials</a>
            <a id="scheme" href="mailto:test@example.test">Mail</a>
            <a id="fragment" href="#details">Fragment</a>
            <a id="download" href="file.html" download>Download</a>
            <div id="not-link" href="details.html">Not a link</div>
            <template><a id="template" href="details.html">Template</a></template>"##,
    );
    for id in [
        "cross",
        "downgrade",
        "credentials",
        "scheme",
        "fragment",
        "download",
        "not-link",
        "template",
    ] {
        assert!(
            view.begin_named_link_navigation(id).unwrap().is_none(),
            "{id}"
        );
    }
    assert_eq!(view.pending_navigation(), None);
}

#[test]
fn painted_link_navigation_requires_the_current_scrolled_frame_and_uses_host_policy() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        r#"<!doctype html><base href="/assets/">
        <style>body{margin:0} div{height:170px} a{display:block;width:60px;height:20px;background:red}</style>
        <div></div><a href="details.html"><span>Details</span></a>
        <a href="denied.html">Denied</a><a href="details.html" inert>Inert</a><div></div>"#,
    );
    let (previous, _) = navigate(&mut view, URL);
    let click = Point { x: 7.0, y: 6.0 };
    assert!(view.begin_painted_link_navigation(click).unwrap().is_none());
    assert!(
        view.scroll_root_to(Point { x: 0.0, y: 170.0 })
            .unwrap()
            .changed()
    );
    assert!(view.begin_painted_link_navigation(click).unwrap().is_none());
    assert_eq!(view.pending_navigation(), Some(previous));
    view.render(VIEWPORT).unwrap();
    assert!(
        view.begin_painted_link_navigation(Point {
            x: f32::NAN,
            y: 6.0
        })
        .unwrap()
        .is_none()
    );
    assert!(
        view.begin_painted_link_navigation(Point {
            x: VIEWPORT.width,
            y: 6.0
        })
        .unwrap()
        .is_none()
    );
    assert!(
        view.begin_painted_link_navigation(Point { x: 7.0, y: 46.0 })
            .unwrap()
            .is_none()
    );
    assert_eq!(
        view.begin_painted_link_navigation(Point { x: 7.0, y: 26.0 })
            .unwrap(),
        Some(NavigationStartOutcome::Blocked),
    );
    assert_eq!(view.pending_navigation(), Some(previous));
    let Some(NavigationStartOutcome::Started(start)) =
        view.begin_painted_link_navigation(click).unwrap()
    else {
        panic!("expected a navigation from the visible link");
    };
    assert_eq!(start.superseded(), Some(previous));
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/assets/details.html"
    );
}

#[test]
fn document_link_activation_requires_the_same_pointer_anchor_and_frame() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        "<!doctype html><style>
            body{margin:0} a{display:block;width:60px;height:20px;background:red}
            div{height:160px}</style>
         <a href='details.html'>First</a><a href='details.html'>Second</a>
         <a href='denied.html'>Denied</a><div></div>",
    );
    let first = Point { x: 8.0, y: 8.0 };
    let second = Point { x: 8.0, y: 28.0 };
    let denied = Point { x: 8.0, y: 48.0 };
    let send = |view: &mut View, action, point: Point, pointer_id, shift| {
        view.handle_document_input(&PlatformInputEvent::Pointer(PointerInputEvent {
            action,
            kind: PointerKind::Mouse,
            pointer_id,
            position: PlatformPoint {
                x: point.x,
                y: point.y,
            },
            button: matches!(action, PointerAction::Down | PointerAction::Up)
                .then_some(PointerButton::Primary),
            buttons: PointerButtons::from_bits(
                if matches!(action, PointerAction::Down | PointerAction::Move) {
                    PointerButtons::PRIMARY
                } else {
                    0
                },
            ),
            pressure: None,
            modifiers: ModifierState {
                shift,
                ..ModifierState::default()
            },
        }))
        .unwrap()
    };
    use PointerAction::{Cancel, Down, Leave, Move, Up};

    for (action, point, id, shift) in [
        (Up, first, 1, false),
        (Down, first, 1, false),
        (Up, second, 1, false),
        (Down, first, 1, false),
        (Move, second, 1, false),
        (Up, first, 1, false),
        (Down, first, 1, false),
        (Cancel, first, 1, false),
        (Up, first, 1, false),
        (Down, first, 1, false),
        (Leave, first, 1, false),
        (Up, first, 1, false),
        (Down, first, 1, true),
        (Up, first, 1, false),
        (Down, first, 1, false),
        (Up, first, 1, true),
        (Down, first, 1, false),
    ] {
        assert_eq!(send(&mut view, action, point, id, shift), None);
    }
    view.scroll_root_by(Point { x: 0.0, y: 1.0 }).unwrap();
    view.render(VIEWPORT).unwrap();
    assert_eq!(send(&mut view, Up, first, 1, false), None);
    assert_eq!(send(&mut view, Down, first, 1, false), None);
    view.render(Size {
        width: 140.0,
        ..VIEWPORT
    })
    .unwrap();
    assert_eq!(send(&mut view, Up, first, 1, false), None);
    assert!(view.pending_navigation().is_none());

    assert_eq!(send(&mut view, Down, denied, 1, false), None);
    assert_eq!(
        send(&mut view, Up, denied, 1, false),
        Some(NavigationStartOutcome::Blocked)
    );
    assert!(view.pending_navigation().is_none());

    assert_eq!(send(&mut view, Down, first, 1, false), None);
    assert_eq!(send(&mut view, Up, first, 2, false), None);
    let Some(NavigationStartOutcome::Started(start)) = send(&mut view, Up, first, 1, false) else {
        panic!("expected link release from the original pointer");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/catalog/details.html"
    );
    assert_eq!(send(&mut view, Up, first, 1, false), None);
    assert_eq!(
        view.pending_navigation(),
        Some(start.transport().navigation())
    );
}

#[test]
fn keyboard_tabindex_order_preserves_host_navigation_policy() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        "<!doctype html><style>a{display:block;width:60px;height:20px;background:red}</style>
         <a href=/ordinary.html>Ordinary</a><a tabindex=2 href=/second.html>Second</a>
         <a tabindex=1 href=/denied.html>First</a>",
    );
    let key = |name| {
        PlatformInputEvent::Keyboard(KeyboardInputEvent {
            state: KeyState::Pressed,
            physical_key: PhysicalKey::code(name).unwrap(),
            key: KeyValue::named(name).unwrap(),
            repeat: false,
            modifiers: ModifierState::default(),
        })
    };
    let (previous, _) = navigate(&mut view, URL);
    assert_eq!(view.handle_document_input(&key("Tab")).unwrap(), None);
    assert_eq!(
        view.handle_document_input(&key("Enter")).unwrap(),
        Some(NavigationStartOutcome::Blocked)
    );
    assert_eq!(view.pending_navigation(), Some(previous));
    assert_eq!(view.handle_document_input(&key("Tab")).unwrap(), None);
    let Some(NavigationStartOutcome::Started(start)) =
        view.handle_document_input(&key("Enter")).unwrap()
    else {
        panic!("expected the second positive tabindex target");
    };
    assert_eq!(start.superseded(), Some(previous));
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/second.html"
    );
}

#[test]
fn painted_link_navigation_does_not_pass_through_a_painted_sibling() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        "<!doctype html><style>
            body {margin:0}
            main {display:grid;grid-template-columns:80px;grid-template-rows:24px}
            a,div {grid-column-start:1;grid-row-start:1;height:24px}
            a {background:red}
            div {width:20px;background:blue}
        </style><main><a href=item.html>Item</a><div></div></main>",
    );
    let pixels = view.render(VIEWPORT).unwrap().framebuffer.to_rgba8();
    let offset = (10 * VIEWPORT.width as usize + 8) * 4;
    assert_eq!(&pixels[offset..offset + 4], &[0, 0, 255, 255]);
    assert!(
        view.begin_painted_link_navigation(Point { x: 8.0, y: 10.0 })
            .unwrap()
            .is_none()
    );
    assert!(view.pending_navigation().is_none());
    let tab = PlatformInputEvent::Keyboard(KeyboardInputEvent {
        state: KeyState::Pressed,
        physical_key: PhysicalKey::code("Tab").unwrap(),
        key: KeyValue::named("Tab").unwrap(),
        repeat: false,
        modifiers: ModifierState::default(),
    });
    assert_eq!(view.handle_document_input(&tab).unwrap(), None);
    let focused = view.render(VIEWPORT).unwrap().framebuffer.to_rgba8();
    assert_eq!(&focused[8 * 4..9 * 4], &[0, 0, 0, 255]);
    assert!(
        view.begin_painted_link_navigation(Point { x: 8.0, y: 0.0 })
            .unwrap()
            .is_none()
    );
    let Some(NavigationStartOutcome::Started(start)) = view
        .begin_painted_link_navigation(Point { x: 50.0, y: 10.0 })
        .unwrap()
    else {
        panic!("expected a navigation through the uncovered part of the link");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/catalog/item.html"
    );
}

const FORM_STYLE: &str = "<!doctype html><style>body{margin:0}input{display:none}button{display:block;width:80px;height:24px;background:red}</style>";
const FORM_FIELD: &str = "<input id=term name=q required>";
const SUBMIT_POINT: Point = Point { x: 10.0, y: 12.0 };

#[test]
fn document_button_click_submits_its_own_form_and_requires_a_complete_gesture() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        "<!doctype html><style>
            body{margin:0} input,button{display:block;width:100px;height:20px;background:silver}
         </style><form action=/private><input name=other value=old></form>
         <form action=/search><input name=q value='default query' required>
         <button disabled name=mode value=disabled>Disabled</button>
         <button name=mode value=search>Search</button></form>",
    );
    let send = |view: &mut View, action: PointerAction, y| {
        view.handle_document_input(&PlatformInputEvent::Pointer(PointerInputEvent {
            action,
            kind: PointerKind::Mouse,
            pointer_id: 1,
            position: PlatformPoint { x: 8.0, y },
            button: matches!(action, PointerAction::Down | PointerAction::Up)
                .then_some(PointerButton::Primary),
            buttons: PointerButtons::from_bits(if action == PointerAction::Down {
                PointerButtons::PRIMARY
            } else {
                0
            }),
            pressure: None,
            modifiers: ModifierState::default(),
        }))
        .unwrap()
    };
    use PointerAction::{Cancel, Down, Up};
    for (action, y) in [(Down, 8.0), (Up, 8.0)] {
        assert_eq!(send(&mut view, action, y), None);
    }
    view.handle_document_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
        text: "private edit".into(),
    }))
    .unwrap();
    assert!(
        view.focused_form_text_value()
            .unwrap()
            .contains("private edit")
    );
    view.render(VIEWPORT).unwrap();

    const DISABLED: f32 = 48.0;
    const SEARCH: f32 = 68.0;
    for (action, y) in [
        (Up, SEARCH),
        (Down, DISABLED),
        (Up, DISABLED),
        (Down, SEARCH),
        (Up, DISABLED),
        (Down, SEARCH),
        (Cancel, SEARCH),
        (Up, SEARCH),
    ] {
        assert_eq!(send(&mut view, action, y), None);
        assert!(view.pending_navigation().is_none());
    }
    assert_eq!(send(&mut view, Down, SEARCH), None);
    let Some(NavigationStartOutcome::Started(start)) = send(&mut view, Up, SEARCH) else {
        panic!("expected a GET from the painted submitter");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/search?q=default+query&mode=search"
    );
}

#[test]
fn painted_get_form_uses_current_document_for_empty_action_and_applies_host_policy() {
    let mut view = new_view(ResourceBudget::default());
    let html = format!(
        "{FORM_STYLE}<base href=/assets/><form action=''>{FORM_FIELD}<button>Find</button></form>"
    );
    commit_fixture(&mut view, &html);
    let (previous, _) = navigate(&mut view, URL);
    for (field, text) in [
        ("missing", "query"),
        ("term", "\r\n"),
        ("term", &"x".repeat(1025)),
    ] {
        assert_eq!(
            view.begin_painted_get_form_navigation(SUBMIT_POINT, field, text)
                .unwrap(),
            None
        );
    }
    assert_eq!(view.pending_navigation(), Some(previous));
    let Some(NavigationStartOutcome::Started(start)) = view
        .begin_painted_get_form_navigation(SUBMIT_POINT, "term", "snow + 雪")
        .unwrap()
    else {
        panic!("expected a GET form navigation");
    };
    assert_eq!(start.superseded(), Some(previous));
    assert_eq!(start.transport().request().method().as_str(), "GET");
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/catalog/index.html?q=snow+%2B+%E9%9B%AA"
    );

    let html =
        format!("{FORM_STYLE}<form action=/denied.html>{FORM_FIELD}<button>Find</button></form>");
    commit_fixture(&mut view, &html);
    assert_eq!(
        view.begin_painted_get_form_navigation(SUBMIT_POINT, "term", "query")
            .unwrap(),
        Some(NavigationStartOutcome::Blocked)
    );
    assert_eq!(view.pending_navigation(), None);
}

#[test]
fn painted_get_form_declines_unsupported_fields_targets_and_enforcing_csp() {
    let mut view = new_view(ResourceBudget::default());
    for (form, attrs, extra) in [
        ("method=post", "", ""),
        ("action=https://other.example.test/", "", ""),
        ("target=_blank", "", ""),
        ("", "disabled", ""),
        ("", "formaction=/different", ""),
        ("", "", "<input id=other name=additional>"),
        ("", "", "<input type=password name=private>"),
    ] {
        let html = format!(
            "{FORM_STYLE}<form {form}>{FORM_FIELD}{extra}<button {attrs}>Find</button></form>"
        );
        commit_fixture(&mut view, &html);
        assert_eq!(
            view.begin_painted_get_form_navigation(SUBMIT_POINT, "term", "query")
                .unwrap(),
            None,
            "{form} {attrs} {extra}"
        );
        assert_eq!(view.pending_navigation(), None);
    }
    let html = format!(
        "{FORM_STYLE}<form id=search>{FORM_FIELD}<button>Find</button></form><input form=search type=hidden name=external>"
    );
    commit_fixture(&mut view, &html);
    assert_eq!(
        view.begin_painted_get_form_navigation(SUBMIT_POINT, "term", "query")
            .unwrap(),
        None
    );
    let html = format!(
        "{FORM_STYLE}<meta http-equiv=content-security-policy content=\"form-action 'none'\"><form>{FORM_FIELD}<button>Find</button></form>"
    );
    commit_fixture(&mut view, &html);
    assert_eq!(
        view.begin_painted_get_form_navigation(SUBMIT_POINT, "term", "query")
            .unwrap(),
        None
    );

    let mut headers = HeaderList::default();
    headers
        .append("content-type", "text/html; charset=utf-8")
        .unwrap();
    headers
        .append("content-security-policy", "form-action 'none'")
        .unwrap();
    let html = format!("{FORM_STYLE}<form>{FORM_FIELD}<button>Find</button></form>");
    let (id, _) = navigate(&mut view, URL);
    let reply = FetchResponse::try_new(
        Some(WebUrl::parse(URL).unwrap()),
        200,
        headers,
        html.into_bytes(),
        usize::MAX,
    )
    .unwrap();
    assert!(matches!(
        view.complete_navigation(id, reply),
        NavigationCompletion::Committed(_)
    ));
    view.render(VIEWPORT).unwrap();
    assert_eq!(
        view.begin_painted_get_form_navigation(SUBMIT_POINT, "term", "query")
            .unwrap(),
        None
    );
}

const EDITABLE_FORM_STYLE: &str = "<!doctype html><style>body{margin:0}input{display:block;width:80px;height:20px;background:silver}button{display:block;width:80px;height:24px;background:red}</style>";
const TEXT_INPUT_POINT: Point = Point { x: 10.0, y: 8.0 };

fn enter_key() -> KeyboardInputEvent {
    named_key("Enter")
}

fn named_key(name: &str) -> KeyboardInputEvent {
    KeyboardInputEvent {
        state: KeyState::Pressed,
        physical_key: PhysicalKey::code(name).unwrap(),
        key: KeyValue::named(name).unwrap(),
        repeat: false,
        modifiers: ModifierState::default(),
    }
}

#[test]
fn fallback_text_keeps_its_grapheme_and_repaints_after_deletion() {
    let field = |value: &str| {
        let mut view = new_view(ResourceBudget::default());
        commit_fixture(
            &mut view,
            &format!("{EDITABLE_FORM_STYLE}<form><input name=q value='{value}'></form>"),
        );
        assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
        view
    };
    let frame = |view: &mut View| view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    let mut view = field("AѠЯ😀\u{fe0f}");
    assert_eq!(frame(&mut view), frame(&mut field("AѠЯ😀")));
    assert_ne!(frame(&mut view), frame(&mut field("AѠЯ\u{10ffff}")));
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Keyboard(named_key("Backspace")))
            .unwrap(),
        FormInputOutcome::ValueChanged
    );
    assert_eq!(view.focused_form_text_value(), Some("AѠЯ"));
    assert_eq!(frame(&mut view), frame(&mut field("AѠЯ")));
}

#[test]
fn arrow_keys_and_backspace_edit_graphemes_in_the_frame_and_get_query() {
    use FormInputOutcome::{CaretMoved, Ignored, ValueChanged};

    let mut view = new_view(ResourceBudget::default());
    let html = format!(
        "{EDITABLE_FORM_STYLE}<form action=/results><input name=q value='Ae\u{301}👩🏽‍💻Z'><button>Find</button></form>"
    );
    commit_fixture(&mut view, &html);
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    let original = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    let press = |view: &mut View, key| {
        view.handle_form_input(&PlatformInputEvent::Keyboard(named_key(key)))
            .unwrap()
    };
    assert_eq!(press(&mut view, "ArrowRight"), Ignored);
    assert_eq!(press(&mut view, "ArrowLeft"), CaretMoved);
    let moved = view.render(VIEWPORT).unwrap();
    assert_ne!(moved.framebuffer.stable_hash64(), original);
    assert!(!moved.damage.rects.is_empty());
    assert_eq!(view.focused_form_text_value(), Some("Ae\u{301}👩🏽‍💻Z"));
    view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::CompositionStart))
        .unwrap();
    assert_eq!(press(&mut view, "Backspace"), Ignored);
    view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::CompositionEnd {
        text: String::new(),
    }))
    .unwrap();
    assert_eq!(press(&mut view, "ArrowLeft"), CaretMoved);
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Keyboard(KeyboardInputEvent {
            repeat: true,
            ..named_key("Backspace")
        }))
        .unwrap(),
        ValueChanged
    );
    assert_eq!(view.focused_form_text_value(), Some("A👩🏽‍💻Z"));
    assert_eq!(press(&mut view, "ArrowRight"), CaretMoved);
    assert_eq!(press(&mut view, "Backspace"), ValueChanged);
    assert_eq!(view.focused_form_text_value(), Some("AZ"));

    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
            text: "雪\r\n &é".into(),
        }))
        .unwrap(),
        ValueChanged
    );
    assert_eq!(view.focused_form_text_value(), Some("A雪 &éZ"));
    let edited = view.render(VIEWPORT).unwrap();
    assert_ne!(edited.framebuffer.stable_hash64(), original);
    assert_eq!(edited.image_resources.len(), 1);
    let FormInputOutcome::Submission(NavigationStartOutcome::Started(start)) =
        press(&mut view, "Enter")
    else {
        panic!("expected edited GET submission");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/results?q=A%E9%9B%AA+%26%C3%A9Z"
    );
}

#[test]
fn highlighted_graphemes_are_replaced_or_deleted_before_submission() {
    use FormInputOutcome::{CaretMoved, SelectionChanged, ValueChanged};

    let mut view = new_view(ResourceBudget::default());
    let html = format!(
        "{EDITABLE_FORM_STYLE}<form action=/results><input name=q value='Ae\u{301}👩🏽‍💻Z'><button>Find</button></form>"
    );
    commit_fixture(&mut view, &html);
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    let press = |view: &mut View, key, shift| {
        view.handle_form_input(&PlatformInputEvent::Keyboard(KeyboardInputEvent {
            modifiers: ModifierState {
                shift,
                ..ModifierState::default()
            },
            ..named_key(key)
        }))
        .unwrap()
    };
    assert_eq!(press(&mut view, "ArrowLeft", false), CaretMoved);
    let caret_only = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    assert_eq!(press(&mut view, "ArrowLeft", true), SelectionChanged);
    let selected = view.render(VIEWPORT).unwrap();
    let selected_hash = selected.framebuffer.stable_hash64();
    assert_ne!(selected_hash, caret_only);
    assert!(!selected.damage.rects.is_empty());
    assert_eq!(view.focused_form_text_value(), Some("Ae\u{301}👩🏽‍💻Z"));
    assert_eq!(press(&mut view, "ArrowLeft", true), SelectionChanged);
    assert_eq!(press(&mut view, "ArrowRight", true), SelectionChanged);
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        selected_hash
    );

    assert_eq!(press(&mut view, "ArrowRight", false), SelectionChanged);
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        caret_only
    );
    assert_eq!(press(&mut view, "ArrowLeft", false), CaretMoved);
    assert_eq!(press(&mut view, "ArrowRight", true), SelectionChanged);
    assert_eq!(press(&mut view, "Backspace", false), ValueChanged);
    assert_eq!(view.focused_form_text_value(), Some("Ae\u{301}Z"));
    assert_eq!(press(&mut view, "ArrowLeft", true), SelectionChanged);
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
            text: "雪 &é".into(),
        }))
        .unwrap(),
        ValueChanged
    );
    assert_eq!(view.focused_form_text_value(), Some("A雪 &éZ"));
    let edited = view.render(VIEWPORT).unwrap();
    assert_ne!(edited.framebuffer.stable_hash64(), selected_hash);
    let FormInputOutcome::Submission(NavigationStartOutcome::Started(start)) =
        press(&mut view, "Enter", false)
    else {
        panic!("expected edited GET submission");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/results?q=A%E9%9B%AA+%26%C3%A9Z"
    );
}

#[test]
fn mouse_drag_uses_the_current_scrolled_frame_and_submits_its_replacement() {
    use FormInputOutcome::{CaretMoved, Ignored, SelectionChanged, ValueChanged};

    let mut view = new_view(ResourceBudget::default());
    let html = format!(
        "{EDITABLE_FORM_STYLE}<div style='height:140px'></div><form action=/results><input name=q value='Ae\u{301}Z'><button>Find</button></form><div style='height:140px'></div>"
    );
    commit_fixture(&mut view, &html);
    let mouse = |view: &mut View, action, pointer_id, x| {
        view.handle_form_input(&PlatformInputEvent::Pointer(PointerInputEvent {
            action,
            kind: PointerKind::Mouse,
            pointer_id,
            position: PlatformPoint { x, y: 8.0 },
            button: matches!(action, PointerAction::Down | PointerAction::Up)
                .then_some(PointerButton::Primary),
            buttons: PointerButtons::from_bits(
                if matches!(action, PointerAction::Down | PointerAction::Move) {
                    PointerButtons::PRIMARY
                } else {
                    0
                },
            ),
            pressure: None,
            modifiers: ModifierState::default(),
        }))
        .unwrap()
    };
    view.scroll_root_to(Point { x: 0.0, y: 140.0 }).unwrap();
    assert_eq!(mouse(&mut view, PointerAction::Down, 1, 9.0), Ignored);
    view.render(VIEWPORT).unwrap();
    assert_eq!(mouse(&mut view, PointerAction::Down, 1, 9.0), CaretMoved);
    let caret = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    assert_eq!(mouse(&mut view, PointerAction::Move, 2, 20.0), Ignored);
    assert_eq!(
        mouse(&mut view, PointerAction::Move, 1, 20.0),
        SelectionChanged
    );
    let selection = view.render(VIEWPORT).unwrap();
    assert_ne!(selection.framebuffer.stable_hash64(), caret);
    assert!(
        selection
            .framebuffer
            .to_rgba8()
            .chunks_exact(4)
            .any(|pixel| pixel == [35, 89, 158, 255])
    );
    assert_eq!(mouse(&mut view, PointerAction::Up, 1, 20.0), Ignored);
    assert_eq!(mouse(&mut view, PointerAction::Move, 1, 25.0), Ignored);
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
            text: "雪 &é".into(),
        }))
        .unwrap(),
        ValueChanged
    );
    assert_eq!(view.focused_form_text_value(), Some("A雪 &éZ"));
    assert_eq!(mouse(&mut view, PointerAction::Down, 1, 0.0), Ignored);
    view.render(VIEWPORT).unwrap();
    assert_eq!(mouse(&mut view, PointerAction::Down, 1, 0.0), CaretMoved);
    assert_eq!(mouse(&mut view, PointerAction::Cancel, 1, 0.0), Ignored);
    assert_eq!(mouse(&mut view, PointerAction::Move, 1, 25.0), Ignored);
    let FormInputOutcome::Submission(NavigationStartOutcome::Started(start)) = view
        .handle_form_input(&PlatformInputEvent::Keyboard(enter_key()))
        .unwrap()
    else {
        panic!("expected edited GET submission");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/results?q=A%E9%9B%AA+%26%C3%A9Z"
    );
}

#[test]
fn replacement_budget_accounts_for_selection_without_losing_it_on_rejection() {
    use FormInputOutcome::{SelectionChanged, TextLimitExceeded, ValueChanged};

    let mut view = new_view(ResourceBudget::default());
    let original = "x".repeat(1024);
    let html = format!(
        "{EDITABLE_FORM_STYLE}<form><input name=q value='{original}'><button>Find</button></form>"
    );
    commit_fixture(&mut view, &html);
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Keyboard(KeyboardInputEvent {
            modifiers: ModifierState {
                shift: true,
                ..ModifierState::default()
            },
            ..named_key("ArrowLeft")
        }))
        .unwrap(),
        SelectionChanged
    );
    let selected_hash = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    let commit = |view: &mut View, text: &str| {
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
            text: text.into(),
        }))
        .unwrap()
    };
    assert_eq!(commit(&mut view, "é"), TextLimitExceeded);
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        selected_hash
    );
    assert_eq!(view.focused_form_text_value(), Some(original.as_str()));
    assert_eq!(commit(&mut view, "!"), ValueChanged);
    let expected = format!("{}!", &original[..1023]);
    assert_eq!(view.focused_form_text_value(), Some(expected.as_str()));
}

#[test]
fn text_mutations_keep_the_caret_outside_clusters_joined_at_the_edit() {
    use FormInputOutcome::{CaretMoved, Ignored, ValueChanged};

    let mut view = new_view(ResourceBudget::default());
    let html = format!(
        "{EDITABLE_FORM_STYLE}<form><input name=q value='🇦x🇧Z'><button>Find</button></form>"
    );
    commit_fixture(&mut view, &html);
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    let press = |view: &mut View, key| {
        view.handle_form_input(&PlatformInputEvent::Keyboard(named_key(key)))
            .unwrap()
    };
    let commit = |view: &mut View, text: &str| {
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
            text: text.into(),
        }))
        .unwrap()
    };
    assert_eq!(press(&mut view, "ArrowLeft"), CaretMoved);
    assert_eq!(press(&mut view, "ArrowLeft"), CaretMoved);
    assert_eq!(press(&mut view, "Backspace"), ValueChanged);
    assert_eq!(view.focused_form_text_value(), Some("🇦🇧Z"));
    assert_eq!(press(&mut view, "Backspace"), Ignored);
    assert_eq!(commit(&mut view, "🇨"), ValueChanged);
    assert_eq!(commit(&mut view, "Q"), ValueChanged);
    assert_eq!(view.focused_form_text_value(), Some("🇨🇦Q🇧Z"));
}

#[test]
fn focused_get_form_retains_committed_text_and_submits_with_enter() {
    let mut view = new_view(ResourceBudget::default());
    let html = format!(
        "{EDITABLE_FORM_STYLE}<form action=/results><input id=term name=q value='seed:'><button name=go value=first>Find</button><button name=go value=second>Next</button></form>"
    );
    commit_fixture(&mut view, &html);
    let initial_hash = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    let enter = PlatformInputEvent::Keyboard(enter_key());
    assert_eq!(
        view.handle_form_input(&enter).unwrap(),
        FormInputOutcome::Ignored
    );
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    assert_eq!(view.focused_form_text_value(), Some("seed:"));
    let focused = view.render(VIEWPORT).unwrap();
    let focused_hash = focused.framebuffer.stable_hash64();
    assert_ne!(focused_hash, initial_hash);
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::CompositionStart))
            .unwrap(),
        FormInputOutcome::Ignored
    );
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Text(
            TextInputEvent::CompositionUpdate {
                text: "雪".into(),
                selection: None
            }
        ))
        .unwrap(),
        FormInputOutcome::Ignored
    );
    assert_eq!(
        view.handle_form_input(&enter).unwrap(),
        FormInputOutcome::Ignored
    );
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::CompositionEnd {
            text: "雪".into()
        }))
        .unwrap(),
        FormInputOutcome::Ignored
    );
    assert_eq!(view.focused_form_text_value(), Some("seed:"));

    for text in ["雪", " &\r\n café"] {
        assert_eq!(
            view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
                text: text.into()
            }))
            .unwrap(),
            FormInputOutcome::ValueChanged
        );
    }
    assert_eq!(view.focused_form_text_value(), Some("seed:雪 & café"));
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Text(TextInputEvent::Commit {
            text: "x".repeat(1024)
        }))
        .unwrap(),
        FormInputOutcome::TextLimitExceeded
    );
    assert_eq!(view.focused_form_text_value(), Some("seed:雪 & café"));
    let edited = view.render(VIEWPORT).unwrap();
    let edited_hash = edited.framebuffer.stable_hash64();
    assert_ne!(edited_hash, focused_hash);
    assert!(!edited.damage.rects.is_empty());
    assert_eq!(edited.image_resources.len(), 1);
    let unchanged = view.render(VIEWPORT).unwrap();
    assert_eq!(unchanged.framebuffer.stable_hash64(), edited_hash);
    assert!(unchanged.damage.rects.is_empty());
    let resized = view
        .render(Size {
            width: 140.0,
            ..VIEWPORT
        })
        .unwrap();
    assert_eq!(resized.image_resources.len(), 1);
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        edited_hash
    );
    assert!(!view.focus_form_text_input_at(Point { x: 110.0, y: 90.0 }));
    assert_eq!(view.focused_form_text_value(), None);
    let blurred = view.render(VIEWPORT).unwrap();
    let blurred_hash = blurred.framebuffer.stable_hash64();
    assert_ne!(blurred_hash, edited_hash);
    assert_ne!(blurred_hash, initial_hash);
    assert_eq!(blurred.image_resources.len(), 1);
    assert_eq!(
        view.handle_form_input(&enter).unwrap(),
        FormInputOutcome::Ignored
    );
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    assert_eq!(view.focused_form_text_value(), Some("seed:雪 & café"));
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        edited_hash
    );
    for key in [
        KeyboardInputEvent {
            state: KeyState::Released,
            ..enter_key()
        },
        KeyboardInputEvent {
            repeat: true,
            ..enter_key()
        },
        KeyboardInputEvent {
            modifiers: ModifierState {
                control: true,
                ..ModifierState::default()
            },
            ..enter_key()
        },
    ] {
        assert_eq!(
            view.handle_form_input(&PlatformInputEvent::Keyboard(key))
                .unwrap(),
            FormInputOutcome::Ignored
        );
    }
    assert_eq!(view.pending_navigation(), None);
    let FormInputOutcome::Submission(NavigationStartOutcome::Started(start)) =
        view.handle_form_input(&enter).unwrap()
    else {
        panic!("expected implicit form navigation");
    };
    let request = start.transport().request();
    assert_eq!(
        request.url().as_str(),
        "https://app.example.test/results?q=seed%3A%E9%9B%AA+%26+caf%C3%A9&go=first"
    );
    assert_eq!(view.focused_form_text_value(), Some("seed:雪 & café"));
    assert!(matches!(
        view.complete_navigation(
            start.transport().navigation(),
            response(
                request.url().as_str(),
                "text/html; charset=utf-8",
                html.as_bytes()
            )
        ),
        NavigationCompletion::Committed(_)
    ));
    assert_eq!(view.focused_form_text_value(), None);
    assert_eq!(
        view.handle_form_input(&enter).unwrap(),
        FormInputOutcome::Ignored
    );
    let replacement = view.render(VIEWPORT).unwrap();
    assert_eq!(replacement.framebuffer.stable_hash64(), initial_hash);
    assert!(replacement.image_resources.is_empty());
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    assert_eq!(view.focused_form_text_value(), Some("seed:"));
}

#[test]
fn rejected_control_paint_preserves_the_committed_frame() {
    let html = format!("{EDITABLE_FORM_STYLE}<form><input name=q><button>Find</button></form>");
    let mut baseline = new_view(ResourceBudget::default());
    commit_fixture(&mut baseline, &html);
    let original = baseline.render(VIEWPORT).unwrap();
    let max_display_commands = original.display_list.len();
    let mut view = new_view(ResourceBudget {
        max_display_commands,
        ..ResourceBudget::default()
    });
    commit_fixture(&mut view, &html);
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    assert!(matches!(
        view.render(VIEWPORT),
        Err(EngineError::Render(
            rarog_engine::RenderError::DisplayCommandLimitExceeded { .. }
        ))
    ));
    assert!(!view.focus_form_text_input_at(Point { x: 110.0, y: 90.0 }));
    let recovered = view.render(VIEWPORT).unwrap();
    assert_eq!(
        recovered.display_list_revision,
        original.display_list_revision
    );
    assert_eq!(
        recovered.framebuffer.stable_hash64(),
        original.framebuffer.stable_hash64()
    );
    assert!(recovered.image_resources.is_empty());
}

#[test]
fn implicit_get_form_submission_does_not_skip_a_disabled_default_button() {
    let mut view = new_view(ResourceBudget::default());
    let html = format!(
        "{EDITABLE_FORM_STYLE}<form><input name=q value=search><button disabled>Disabled</button><button>Other</button></form>"
    );
    commit_fixture(&mut view, &html);
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Keyboard(enter_key()))
            .unwrap(),
        FormInputOutcome::Ignored
    );
    assert_eq!(view.pending_navigation(), None);
}

fn exchange(
    host: &mut HostControlPlane,
    capability: NavigationContextCapability,
    request: NetworkRequest,
    network: &mut FixtureNetwork,
) -> FetchResponse {
    let operation = host
        .start_navigation_context_network_operation(capability, request, network)
        .unwrap();
    let NetworkPoll::Complete(response) = host
        .poll_navigation_context_network_operation(capability, operation, network)
        .unwrap()
    else {
        panic!("fixture response must be ready");
    };
    response
}

fn new_view(budget: ResourceBudget) -> View {
    Engine::builder()
        .host_policy(FixturePolicy)
        .resource_budget(budget)
        .build()
        .unwrap()
        .create_view(ViewOptions::default())
        .unwrap()
}

fn no_decoder(_: &str, _: &[u8], _: ImageResourceLimits) -> Option<DecodedImage> {
    panic!("image decoder must not run");
}

struct NoScriptEvaluation;

impl DocumentScriptRuntime for NoScriptEvaluation {
    fn evaluate_document_script(
        &mut self,
        _: ScriptSource<'_>,
        _: Option<&str>,
    ) -> Result<Option<String>, ScriptError> {
        panic!("a rejected resource entered the script runtime");
    }
}

#[test]
fn deferred_document_script_is_opt_in_and_discovery_fails_closed() {
    let mut view = new_view(ResourceBudget::default());
    let script = "<script defer src=main.js></script>";
    commit_fixture(&mut view, script);
    assert!(view.begin_document_subresources().unwrap().is_empty());

    for markup in [
        "<script defer async src=main.js></script>",
        "<script defer type=module src=main.js></script>",
        "<script defer integrity=sha256-fixture src=main.js></script>",
        "<script defer src=https://other.example.test/main.js></script>",
        "<script defer src=first.js></script><script defer src=second.js></script>",
        "<meta http-equiv=content-security-policy content=script-src><script defer src=main.js></script>",
    ] {
        commit_fixture(&mut view, markup);
        assert!(
            view.begin_document_subresources_with_deferred_script()
                .unwrap()
                .is_empty(),
            "{markup}"
        );
    }
}

#[test]
fn rejected_or_stale_script_responses_never_enter_the_runtime() {
    const SCRIPT_URL: &str = "https://app.example.test/catalog/main.js";
    const HTML: &str = "<html class=initial><script defer src=main.js></script><link rel=stylesheet href=style.css>";
    let mut view = new_view(ResourceBudget::default());
    let mut runtime = NoScriptEvaluation;
    for (reply_url, mime, body, expected) in [
        (
            "https://other.example.test/main.js",
            "text/javascript",
            b"1".as_slice(),
            DocumentSubresourceError::InvalidResponse,
        ),
        (
            SCRIPT_URL,
            "text/plain",
            b"1".as_slice(),
            DocumentSubresourceError::UnsupportedContentType,
        ),
        (
            SCRIPT_URL,
            "text/javascript; charset=windows-1252",
            b"1".as_slice(),
            DocumentSubresourceError::InvalidScriptEncoding,
        ),
        (
            SCRIPT_URL,
            "text/javascript",
            b"\xFF".as_slice(),
            DocumentSubresourceError::InvalidScriptEncoding,
        ),
    ] {
        commit_fixture(&mut view, HTML);
        let mut batch = view
            .begin_document_subresources_with_deferred_script()
            .unwrap()
            .into_iter();
        let (style, _) = batch.next().unwrap().into_parts();
        let (script, _) = batch.next().unwrap().into_parts();
        assert_eq!(
            view.complete_deferred_document_script(
                script,
                response(reply_url, mime, body),
                &mut runtime
            ),
            Err(DocumentSubresourceError::ScriptNotReady)
        );
        assert!(view.cancel_document_subresource(style));
        assert_eq!(
            view.complete_deferred_document_script(
                script,
                response(reply_url, mime, body),
                &mut runtime
            ),
            Err(expected)
        );
        assert_eq!(
            view.complete_deferred_document_script(
                script,
                response(SCRIPT_URL, "text/javascript", b"1"),
                &mut runtime
            ),
            Ok(false)
        );
        assert_eq!(view.document_element_class(), Some("initial"));
    }
}

#[test]
fn authorized_document_stylesheet_and_raster_image_reach_the_framebuffer() {
    let mut view = new_view(ResourceBudget::default());
    let (navigation, request) = navigate(&mut view, URL);
    let mut host = HostControlPlane::try_new(HostLimits::default()).unwrap();
    let context = host.open_navigation_context(request.url()).unwrap();
    let capability = host
        .grant_navigation_context_network_capability(context.context())
        .unwrap();
    let mut network = FixtureNetwork::default();
    let document = exchange(&mut host, capability, request, &mut network);
    assert!(matches!(
        view.complete_navigation(navigation, document),
        NavigationCompletion::Committed(_)
    ));
    assert_eq!(
        view.begin_document_subresources().unwrap_err(),
        EngineError::NoActiveRenderSession
    );
    let initial = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();

    let mut requests = view.begin_document_subresources().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(view.begin_document_subresources().unwrap().is_empty());
    assert_eq!(requests[0].destination(), RequestDestination::Style);
    assert_eq!(requests[1].destination(), RequestDestination::Image);
    let (image, request) = requests.pop().unwrap().into_parts();
    let image_response = exchange(&mut host, capability, request, &mut network);
    assert!(
        view.complete_document_subresource(image, image_response, |kind, bytes, limits| {
            assert_eq!(kind, "image/png");
            assert_eq!(bytes, IMAGE);
            assert!(limits.max_pixels_per_resource >= 2);
            Some(DecodedImage::try_new(2, 1, vec![Color::rgb(0, 0, 255), Color::BLACK]).unwrap())
        })
        .unwrap()
    );
    let (stylesheet, request) = requests.pop().unwrap().into_parts();
    assert_eq!(stylesheet.navigation(), navigation);
    let stylesheet_response = exchange(&mut host, capability, request, &mut network);
    assert!(
        view.complete_document_subresource(stylesheet, stylesheet_response, no_decoder)
            .unwrap()
    );
    assert_eq!(network.requests, [URL, IMAGE_URL, CSS_URL]);

    for viewport in [
        VIEWPORT,
        Size {
            width: 150.0,
            ..VIEWPORT
        },
    ] {
        let frame = view.render(viewport).unwrap();
        assert_ne!(frame.framebuffer.stable_hash64(), initial);
        assert!(!frame.damage.rects.is_empty());
        let image = frame
            .display_list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::DrawImage { rect, image } => Some((*rect, *image)),
                _ => None,
            })
            .unwrap();
        assert_eq!((image.0.size.width, image.0.size.height), (10.0, 5.0));
        assert!(frame.image_resources.image(image.1).is_some());
        let commands = frame.display_list.commands();
        assert!(commands.iter().any(|command| matches!(command,
            DisplayCommand::DrawText { color, .. } if *color == Color::rgb(255, 0, 0)
        )));
        let pixels = frame.framebuffer.to_rgba8();
        assert!(
            pixels
                .chunks_exact(4)
                .any(|pixel| pixel == [0, 128, 0, 255])
        );
        assert!(
            pixels
                .chunks_exact(4)
                .any(|pixel| pixel == [0, 0, 255, 255])
        );
    }
}

#[test]
fn invalid_cancelled_and_replaced_responses_cannot_install_resources() {
    let mut view = new_view(ResourceBudget::default());
    let html =
        "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css><img src=/image.png>";
    commit_fixture(&mut view, html);
    let original = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    let mut requests = view.begin_document_subresources().unwrap().into_iter();
    let (wrong_url, _) = requests.next().unwrap().into_parts();
    let (cancelled, _) = requests.next().unwrap().into_parts();
    let (replaced, _) = requests.next().unwrap().into_parts();
    let css = b"div { background: red }";
    assert_eq!(
        view.complete_document_subresource(
            wrong_url,
            response(CSS_URL, "text/css", css),
            no_decoder
        ),
        Err(DocumentSubresourceError::InvalidResponse)
    );
    assert!(view.cancel_document_subresource(cancelled));
    assert!(
        !view
            .complete_document_subresource(
                cancelled,
                response(CSS_URL, "text/css", css),
                no_decoder
            )
            .unwrap()
    );
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        original
    );
    commit_fixture(&mut view, html);
    assert!(
        !view
            .complete_document_subresource(
                replaced,
                response(IMAGE_URL, "image/png", IMAGE),
                no_decoder
            )
            .unwrap()
    );
    assert_eq!(view.begin_document_subresources().unwrap().len(), 3);
}

#[test]
fn response_budget_and_stylesheet_rebuild_failure_preserve_the_frame() {
    let built_in_rules = rarog_css::StyleSet::for_document(&rarog_html::parse("")).rule_count();
    let mut view = new_view(ResourceBudget {
        max_document_source_bytes: 256,
        max_css_rules: built_in_rules + 1,
        ..ResourceBudget::default()
    });
    commit_fixture(
        &mut view,
        "<link rel=stylesheet href=/a.css><link rel=stylesheet href=/b.css><link rel=stylesheet href=/c.css><div>Hello</div>",
    );
    let mut requests = view.begin_document_subresources().unwrap().into_iter();
    let (first, first_request) = requests.next().unwrap().into_parts();
    let (second, second_request) = requests.next().unwrap().into_parts();
    let (third, third_request) = requests.next().unwrap().into_parts();
    let too_many = "a {color:red}".repeat(12);
    assert!(matches!(
        view.complete_document_subresource(
            first,
            response(
                first_request.url().as_str(),
                "text/css",
                too_many.as_bytes()
            ),
            no_decoder
        ),
        Err(DocumentSubresourceError::Render(_))
    ));
    let original = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    let css = format!("div {{ background: green }} /*{}*/", " ".repeat(128));
    assert!(
        view.complete_document_subresource(
            second,
            response(second_request.url().as_str(), "text/css", css.as_bytes()),
            no_decoder
        )
        .unwrap()
    );
    let applied = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    assert_ne!(original, applied);
    assert_eq!(
        view.complete_document_subresource(
            third,
            response(third_request.url().as_str(), "text/css", css.as_bytes()),
            no_decoder
        ),
        Err(DocumentSubresourceError::ByteLimitExceeded)
    );
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        applied
    );
}

#[test]
fn enforcing_policy_disables_fetch_until_subresource_csp_is_supported() {
    let mut view = new_view(ResourceBudget::default());
    let html = "<link rel=stylesheet href=/style.css><meta http-equiv=content-security-policy content=\"default-src 'none'\">";
    commit_fixture(&mut view, html);
    assert!(view.begin_document_subresources().unwrap().is_empty());

    let (navigation, _) = navigate(&mut view, URL);
    let mut headers = HeaderList::default();
    headers
        .append("content-type", "text/html; charset=utf-8")
        .unwrap();
    headers
        .append("content-security-policy", "img-src 'none'")
        .unwrap();
    let document = FetchResponse::try_new(
        Some(WebUrl::parse(URL).unwrap()),
        200,
        headers,
        b"<img src=/image.png>".to_vec(),
        256,
    )
    .unwrap();
    assert!(matches!(
        view.complete_navigation(navigation, document),
        NavigationCompletion::Committed(_)
    ));
    view.render(VIEWPORT).unwrap();
    assert!(view.begin_document_subresources().unwrap().is_empty());
}

#[test]
fn mismatched_media_and_invalid_stylesheet_bytes_never_reach_the_renderer() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        "<img src=/image.png><link rel=stylesheet href=/a.css>",
    );
    let original = view.render(VIEWPORT).unwrap().framebuffer.stable_hash64();
    let mut requests = view.begin_document_subresources().unwrap().into_iter();
    let (image, image_request) = requests.next().unwrap().into_parts();
    let (sheet, sheet_request) = requests.next().unwrap().into_parts();

    assert_eq!(
        view.complete_document_subresource(
            image,
            response(image_request.url().as_str(), "image/svg+xml", b"<svg/>"),
            no_decoder,
        ),
        Err(DocumentSubresourceError::UnsupportedContentType)
    );
    assert_eq!(
        view.complete_document_subresource(
            sheet,
            response(sheet_request.url().as_str(), "text/css", &[255]),
            no_decoder,
        ),
        Err(DocumentSubresourceError::InvalidStylesheetEncoding)
    );
    assert_eq!(
        view.render(VIEWPORT).unwrap().framebuffer.stable_hash64(),
        original
    );
}

#[test]
fn document_title_writes_are_atomic_bounded_and_scoped_to_navigation() {
    struct Update(String);
    impl DocumentScriptRuntime for Update {
        fn evaluate_document_script(
            &mut self,
            _: ScriptSource<'_>,
            _: Option<&str>,
        ) -> Result<Option<String>, ScriptError> {
            panic!("expected title binding")
        }

        fn evaluate_document_updates(
            &mut self,
            _: ScriptSource<'_>,
            _: Option<&str>,
            _: &str,
        ) -> Result<rarog_script::DocumentUpdates, ScriptError> {
            Ok(rarog_script::DocumentUpdates {
                class_name: Some("changed".into()),
                title: Some(self.0.clone()),
            })
        }
    }

    fn update(view: &mut View, title: &str) -> Result<bool, DocumentSubresourceError> {
        let script = view
            .begin_document_subresources_with_deferred_script()
            .unwrap()
            .pop()
            .unwrap()
            .into_parts()
            .0;
        view.complete_deferred_document_script(
            script,
            response(
                "https://app.example.test/catalog/main.js",
                "text/javascript",
                b"1",
            ),
            &mut Update(title.to_owned()),
        )
    }

    let mut view = new_view(ResourceBudget {
        max_text_scalars: 64,
        ..ResourceBudget::default()
    });
    let script = "<script defer src=main.js></script>";
    commit_fixture(&mut view, script);
    assert_eq!(view.document_title(), None);
    assert_eq!(
        update(&mut view, "  🦅\n  Каталог\u{a0}книг <b>  "),
        Ok(true)
    );
    view.render(VIEWPORT).unwrap();
    assert_eq!(
        view.document_title().as_deref(),
        Some("🦅 Каталог\u{a0}книг <b>")
    );
    assert_eq!(view.document_element_class(), Some("changed"));

    let page = format!("<title>Old</title><title>Other</title>{script}");
    for (title, error) in [
        (
            "x".repeat(65),
            DocumentSubresourceError::ScriptMutationFailed,
        ),
        (
            "🦅".repeat(2049),
            DocumentSubresourceError::ByteLimitExceeded,
        ),
    ] {
        commit_fixture(&mut view, &page);
        assert_eq!(update(&mut view, &title), Err(error));
        assert_eq!(view.document_title().as_deref(), Some("Old"));
        assert_eq!(view.document_element_class(), None);
    }
    commit_fixture(&mut view, &page);
    assert_eq!(update(&mut view, ""), Ok(true));
    view.render(VIEWPORT).unwrap();
    assert_eq!(view.document_title().as_deref(), Some(""));
    commit_fixture(&mut view, "<p>Other page</p>");
    assert_eq!(view.document_title(), None);
}

#[test]
fn hidden_items_do_not_capture_input_or_change_get_form_values() {
    const STYLE: &str = "<!doctype html><style>
          body {margin:0}
          input, button {display:block;width:90px;height:20px;background:silver}
          a {height:20px;width:90px;background:red}
          </style>";
    let visible_start = "<form action='/results'><input name=q value='Guide Гид'>";
    let visible_end = "<button>Find</button></form>";
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(&mut view, &format!("{STYLE}{visible_start}{visible_end}"));
    let expected = view.render(VIEWPORT).unwrap().framebuffer.to_rgba8();

    let hidden_link = "<div hidden><a href='/ignored'>Link Ссылка</a></div>";
    let hidden_inputs = "<input type='HiDdEn' name=lang value='ru-RU' style='display:block!important;background:red'>
         <input type=hidden name=_charset_ value=ignored>
         <input type=hidden disabled name=ignore value=unused>";
    commit_fixture(
        &mut view,
        &format!("{STYLE}{hidden_link}{visible_start}{hidden_inputs}{visible_end}"),
    );
    assert!(
        view.render(VIEWPORT).unwrap().framebuffer.to_rgba8() == expected,
        "hidden controls or the hidden link changed the visible frame"
    );
    assert_eq!(
        view.begin_painted_link_navigation(Point { x: 10.0, y: 10.0 })
            .unwrap(),
        None
    );
    assert!(view.focus_form_text_input_at(TEXT_INPUT_POINT));
    assert_eq!(view.focused_form_text_value(), Some("Guide Гид"));
    let FormInputOutcome::Submission(NavigationStartOutcome::Started(start)) = view
        .handle_form_input(&PlatformInputEvent::Keyboard(enter_key()))
        .unwrap()
    else {
        panic!("expected GET submission with hidden fields");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/results?q=Guide+%D0%93%D0%B8%D0%B4&lang=ru-RU&_charset_=UTF-8"
    );
}

#[test]
fn fieldset_first_legend_exempts_controls_but_other_disabled_entries_are_omitted() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        &format!(
            "{EDITABLE_FORM_STYLE}<form action=/results><fieldset disabled>
             <input name=before value=ignored>
             <legend><input name=q value='Guide Гид'>
               <input type=hidden name=lang value=ru>
               <fieldset disabled><input type=hidden name=nested value=ignored></fieldset>
               <button name=go value=search>Find</button></legend>
             <legend><input type=hidden name=later value=ignored></legend>
             <input type=hidden name=after value=ignored>
             </fieldset></form>"
        ),
    );

    assert!(!view.focus_form_text_input_at(TEXT_INPUT_POINT));
    let tab = PlatformInputEvent::Keyboard(KeyboardInputEvent {
        physical_key: PhysicalKey::code("Tab").unwrap(),
        key: KeyValue::named("Tab").unwrap(),
        ..enter_key()
    });
    assert_eq!(view.handle_document_input(&tab).unwrap(), None);
    assert_eq!(view.focused_form_text_value(), Some("Guide Гид"));
    view.render(VIEWPORT).unwrap();
    assert_eq!(view.handle_document_input(&tab).unwrap(), None);
    assert_eq!(view.focused_form_text_value(), None);
    view.render(VIEWPORT).unwrap();
    let Some(NavigationStartOutcome::Started(start)) = view
        .handle_document_input(&PlatformInputEvent::Keyboard(enter_key()))
        .unwrap()
    else {
        panic!("the submit button in the first legend should be reachable by Tab");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/results?q=Guide+%D0%93%D0%B8%D0%B4&lang=ru&go=search"
    );
}

#[test]
fn fieldset_disabled_default_button_blocks_enter_but_allows_enabled_submitter() {
    let mut view = new_view(ResourceBudget::default());
    commit_fixture(
        &mut view,
        &format!(
            "{EDITABLE_FORM_STYLE}<form action=/results>
             <fieldset disabled><button name=go value=disabled>Disabled</button></fieldset>
             <fieldset><input id=term name=q value=ready><button name=go value=enabled>Find</button></fieldset>
             </form>"
        ),
    );

    assert!(view.focus_form_text_input_at(Point { x: 10.0, y: 28.0 }));
    assert_eq!(
        view.handle_form_input(&PlatformInputEvent::Keyboard(enter_key()))
            .unwrap(),
        FormInputOutcome::Ignored,
    );
    assert_eq!(
        view.begin_painted_get_form_navigation(Point { x: 10.0, y: 8.0 }, "term", "ready")
            .unwrap(),
        None
    );
    let Some(NavigationStartOutcome::Started(start)) = view
        .begin_painted_get_form_navigation(Point { x: 10.0, y: 48.0 }, "term", "ready")
        .unwrap()
    else {
        panic!("an enabled submitter should work after a disabled default button");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/results?q=ready&go=enabled"
    );
}

#[test]
fn choice_form_submits_initial_checked_values_in_document_order() {
    let mut view = new_view(ResourceBudget::default());
    let choices = "<input type=CheckBox name=subscribe checked>
         <input type=checkbox name=unchecked value=ignored>
         <input type=checkbox name=empty value='' checked>
         <input type=checkbox name=subscribe value='Да' checked>
         <input type=radio name=plan value=old checked>
         <input type=radio name=Plan value=separate checked>
         <input type=radio name=plan value=new checked>
         <input type=radio name=plan value=unselected>
         <input type=radio name=blocked value=old checked>
         <fieldset disabled><input type=radio name=blocked value=last checked></fieldset>
         <input type=checkbox checked value=nameless>";
    commit_fixture(
        &mut view,
        &format!(
            "{FORM_STYLE}<form action=/results>{FORM_FIELD}{choices}<button name=go value=find>Find</button></form>"
        ),
    );
    let Some(NavigationStartOutcome::Started(start)) = view
        .begin_painted_get_form_navigation(SUBMIT_POINT, "term", "Guide Гид")
        .unwrap()
    else {
        panic!("expected GET submission with checked choice fields");
    };
    assert_eq!(
        start.transport().request().url().as_str(),
        "https://app.example.test/results?q=Guide+%D0%93%D0%B8%D0%B4&subscribe=on&empty=&subscribe=%D0%94%D0%B0&Plan=separate&plan=new&go=find"
    );
}

#[test]
fn choice_form_checks_required_states_and_preserves_pending_navigation() {
    let mut view = new_view(ResourceBudget::default());
    let checkbox = "<input type=checkbox name=consent required>";
    let radio = "<input type=radio name=plan required disabled><input type=radio name=plan value=available>";
    let selected_radio =
        "<input type=radio name=plan required disabled><input type=radio name=plan checked>";
    for (form, choices, button, expected_query) in [
        ("", checkbox, "", None),
        ("", radio, "", None),
        ("", selected_radio, "", Some("q=ready&plan=on")),
        ("novalidate", checkbox, "", Some("q=ready")),
        ("", radio, "formnovalidate", Some("q=ready")),
    ] {
        commit_fixture(
            &mut view,
            &format!(
                "{FORM_STYLE}<form {form} action=/results>{FORM_FIELD}{choices}<button {button}>Find</button></form>"
            ),
        );
        let (previous, _) = navigate(&mut view, URL);
        let outcome = view
            .begin_painted_get_form_navigation(SUBMIT_POINT, "term", "ready")
            .unwrap();
        if let Some(query) = expected_query {
            let Some(NavigationStartOutcome::Started(start)) = outcome else {
                panic!("expected GET with {query}");
            };
            assert_eq!(start.superseded(), Some(previous));
            assert_eq!(
                start.transport().request().url().as_str(),
                format!("https://app.example.test/results?{query}")
            );
        } else {
            assert_eq!(outcome, None);
            assert_eq!(view.pending_navigation(), Some(previous));
        }
    }
}

#[test]
fn choice_form_counts_only_submitted_controls_toward_the_entry_limit() {
    let mut view = new_view(ResourceBudget::default());
    let unchecked = "<input type=checkbox name=inactive>".repeat(32);
    let active = "<input type=checkbox name=active checked>";
    let mut fields = active.repeat(15);
    for overflow in [false, true] {
        commit_fixture(
            &mut view,
            &format!(
                "{FORM_STYLE}<form action=/results>{FORM_FIELD}{fields}{unchecked}<button>Find</button></form>"
            ),
        );
        let outcome = view
            .begin_painted_get_form_navigation(SUBMIT_POINT, "term", "ready")
            .unwrap();
        if overflow {
            assert_eq!(outcome, None);
            assert!(view.pending_navigation().is_none());
        } else {
            let Some(NavigationStartOutcome::Started(start)) = outcome else {
                panic!("unchecked fields must not consume the GET entry budget");
            };
            assert_eq!(
                start
                    .transport()
                    .request()
                    .url()
                    .as_str()
                    .matches("&active=on")
                    .count(),
                15
            );
        }
        fields.push_str(active);
    }
}
