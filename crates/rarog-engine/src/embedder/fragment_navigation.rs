use crate::RenderSession;
use rarog_dom::{Document, Namespace, NodeId, NodeKind};
use rarog_layout::fragment_for_dom;
use rarog_types::Point;
use rarog_url::WebUrl;

pub(super) fn initial_scroll_position(
    session: &RenderSession,
    url: &WebUrl,
    viewport_width: f32,
) -> Option<Point> {
    let node = indicated_element(session.document(), url)?;
    let rect = fragment_for_dom(&session.layout().fragments, node)?
        .boxes
        .border_box;
    // The initial root viewport starts at x=0. Reveal the nearest horizontal edge.
    let x = if rect.origin.x <= 0.0 {
        0.0
    } else if rect.size.width > viewport_width {
        rect.origin.x
    } else {
        (rect.origin.x + rect.size.width - viewport_width).max(0.0)
    };
    Some(Point {
        x,
        y: rect.origin.y,
    })
}

fn indicated_element(document: &Document, url: &WebUrl) -> Option<NodeId> {
    let fragment = url.fragment().filter(|fragment| !fragment.is_empty())?;
    potential_indicated_element(document, fragment).or_else(|| {
        let decoded = url.decoded_fragment()?;
        if decoded == fragment {
            return None;
        }
        potential_indicated_element(document, decoded.as_ref())
    })
}

fn potential_indicated_element(document: &Document, fragment: &str) -> Option<NodeId> {
    let mut legacy_anchor = None;
    let mut stack = vec![document.root()];
    while let Some(id) = stack.pop() {
        let node = document.node(id)?;
        if let NodeKind::Element(element) = &node.kind {
            if element
                .attributes
                .get("id")
                .is_some_and(|id| id == fragment)
            {
                return Some(id);
            }
            if legacy_anchor.is_none()
                && element.namespace == Namespace::Html
                && element.tag_name.as_str() == "a"
                && element
                    .attributes
                    .get("name")
                    .is_some_and(|name| name == fragment)
            {
                legacy_anchor = Some(id);
            }
        }
        stack.extend(document.children(id)?.iter().rev().copied());
    }
    legacy_anchor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragment_lookup_prefers_raw_ids_then_legacy_anchors_then_decoded_values() {
        let document = rarog_html::parse(
            "<a name='%41' data-case='raw-name'></a>
             <div id='A' data-case='decoded-id'></div>
             <a name='%42' data-case='shadowed-name'></a>
             <span id='%42' data-case='first-raw-id'></span>
             <div id='%42' data-case='second-raw-id'></div>
             <div name='C' data-case='non-anchor'></div>
             <a name='C' data-case='decoded-name'></a>
             <span id='d+e' data-case='literal-plus'></span>",
        );
        for (hash, expected) in [
            ("%41", Some("raw-name")),
            ("%42", Some("first-raw-id")),
            ("%43", Some("decoded-name")),
            ("d%2Be", Some("literal-plus")),
            ("not-found", None),
            ("", None),
        ] {
            let url = WebUrl::parse(&format!("https://example.test/guide#{hash}")).unwrap();
            let case = indicated_element(&document, &url).and_then(|id| {
                let NodeKind::Element(element) = &document.node(id)?.kind else {
                    return None;
                };
                element.attributes.get("data-case").map(String::as_str)
            });
            assert_eq!(case, expected, "{hash}");
        }
    }

    #[test]
    fn initial_fragment_scroll_reveals_the_nearest_horizontal_edge() {
        let url = WebUrl::parse("https://example.test/guide#target").unwrap();
        let viewport = rarog_types::Size {
            width: 100.0,
            height: 64.0,
        };
        let options = crate::RenderOptions {
            viewport,
            ..crate::RenderOptions::default()
        };
        for (width, expected_x) in [(24, 52.0), (150, 128.0)] {
            let source =
                format!("<div id='target' style='margin-left:120px;width:{width}px'>A</div>");
            let render = RenderSession::new(&source, options).unwrap();
            let position = initial_scroll_position(&render, &url, viewport.width).unwrap();
            assert_eq!(position.x, expected_x);
        }
    }
}
