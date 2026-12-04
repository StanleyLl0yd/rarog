use rarog_dom::{Directionality, Document, ElementData, NodeId, NodeKind};
use rarog_engine::{
    IncrementalMode, RenderError, RenderLimits, RenderOptions, RenderSession, render_html,
    render_html_with_limits,
};
use rarog_types::{Color, Size};

fn options() -> RenderOptions {
    RenderOptions {
        viewport: Size {
            width: 160.0,
            height: 90.0,
        },
        background: Color::WHITE,
    }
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

fn update_style(source: &str, style: &str) -> (RenderSession, IncrementalMode) {
    let mut session = RenderSession::new(source, options()).expect("session starts");
    let target = element_with_id(session.document(), "target");
    session
        .document_mut()
        .set_attribute(target, "style", style)
        .expect("style mutation succeeds");
    let mode = session.update().expect("incremental update succeeds").mode;
    (session, mode)
}

fn assert_matches_fresh(session: &RenderSession, source: &str) {
    let fresh = render_html(source, options()).expect("fresh render succeeds");
    assert_eq!(
        session.framebuffer().stable_hash64(),
        fresh.framebuffer.stable_hash64()
    );
}

#[test]
fn deterministic_full_render_contract() {
    let source = "<div style=\"width:80px;height:20px;background:#112233\">Rarog</div>";
    let first = render_html(source, options()).expect("fixture renders");
    let second = render_html(source, options()).expect("fixture renders repeatedly");

    assert_eq!(first.document.snapshot(), second.document.snapshot());
    assert_eq!(first.styles.snapshot(), second.styles.snapshot());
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
        first.deterministic_signature_hash(),
        second.deterministic_signature_hash()
    );
}

#[test]
fn incremental_paths_match_fresh_render() {
    let base = "<div id=\"target\" style=\"width:80px;height:20px;background:#112233\">Rarog</div>";

    let paint_style = "width:80px;height:20px;background:#445566";
    let paint_source =
        "<div id=\"target\" style=\"width:80px;height:20px;background:#445566\">Rarog</div>";
    let (paint, paint_mode) = update_style(base, paint_style);
    assert_eq!(paint_mode, IncrementalMode::PaintOnlyReuse);
    assert_matches_fresh(&paint, paint_source);

    let geometry_style = "width:96px;height:20px;background:#445566";
    let geometry_source =
        "<div id=\"target\" style=\"width:96px;height:20px;background:#445566\">Rarog</div>";
    let (geometry, geometry_mode) = update_style(base, geometry_style);
    assert_eq!(geometry_mode, IncrementalMode::SubtreeRelayout);
    assert_matches_fresh(&geometry, geometry_source);
}

#[test]
fn directionality_changes_update_sibling_paint_with_and_without_layout_reuse() {
    let style = "<style>#swatch { width:20px; height:20px; background:blue }
        :not(:dir(ltr)) + #swatch { background:LiMe }</style>";
    let initial = format!("{style}<div id=trigger dir=ltr></div><div id=swatch></div>");
    let expected = format!("{style}<div id=trigger dir=rtl></div><div id=swatch></div>");
    let mut session = RenderSession::new(&initial, options()).unwrap();
    let trigger = element_with_id(session.document(), "trigger");
    let initial_pixels = session.framebuffer().stable_hash64();
    session
        .document_mut()
        .set_attribute(trigger, "dir", "rtl")
        .unwrap();
    let report = session.update().unwrap();
    assert_eq!(report.mode, IncrementalMode::PaintOnlyReuse);
    assert_ne!(session.framebuffer().stable_hash64(), initial_pixels);
    assert_matches_fresh(&session, &expected);

    let initial = format!(
        "<title>Metadata</title>{style}<div id=trigger dir=auto>123 A</div><div id=swatch></div>"
    );
    let expected = format!(
        "<title>Metadata</title>{style}<div id=trigger dir=auto>123 א</div><div id=swatch></div>"
    );
    let mut session = RenderSession::new(&initial, options()).unwrap();
    let trigger = element_with_id(session.document(), "trigger");
    let text = session.document().children(trigger).unwrap()[0];
    session.document_mut().set_text(text, "123 א").unwrap();
    let report = session.update().unwrap();
    assert_eq!(report.mode, IncrementalMode::FullRebuild);
    let pixels = session.framebuffer().to_rgba8();
    assert!(
        pixels
            .chunks_exact(4)
            .any(|pixel| pixel == [0, 255, 0, 255])
    );
    assert_matches_fresh(&session, &expected);
}

#[test]
fn document_metadata_stays_in_dom_and_out_of_paint() {
    let page = "<!doctype html><title>Document metadata</title><style>p { color: blue }</style><p>Visible</p>";
    let reference = "<!doctype html><style>p { color: #0000ff }</style><p>Visible</p>";
    let actual = render_html(page, options()).unwrap();
    let expected = render_html(reference, options()).unwrap();
    assert!(actual.document.snapshot().contains("Document metadata"));
    assert_eq!(
        actual.framebuffer.to_rgba8(),
        expected.framebuffer.to_rgba8()
    );
    assert!(
        actual
            .framebuffer
            .to_rgba8()
            .chunks_exact(4)
            .any(|pixel| pixel == [0, 0, 255, 255])
    );
}

#[test]
fn normal_whitespace_collapses_across_inline_boundaries_without_rewriting_dom() {
    let source = "<div> \n <span id=word>  A \t </span><span> \n <span>B</span></span> \n</div>
        <div><span> \t </span></div>\n<div>C&nbsp; D</div>";
    let reference = "<div>A B</div><div></div><div>C&nbsp; D</div>";
    let session = RenderSession::new(source, options()).unwrap();
    assert_matches_fresh(&session, reference);
    let word = element_with_id(session.document(), "word");
    let text = session.document().children(word).unwrap()[0];
    assert_eq!(
        session.document().node(text).unwrap().kind,
        NodeKind::Text("  A \t ".into())
    );
    let fragments = rarog_layout::fragments_for_dom(&session.layout().fragments, text);
    assert_eq!(fragments.len(), 1);
    assert_eq!(
        fragments[0].text_range,
        Some(rarog_layout::TextRange::new(2, 4))
    );
}

#[test]
fn incremental_whitespace_updates_rebuild_the_affected_inline_flow() {
    let source = "<div id=target><span id=first>A </span><span> \t B</span></div>";
    let mut session = RenderSession::new(source, options()).unwrap();
    let first = element_with_id(session.document(), "first");
    let text = session.document().children(first).unwrap()[0];
    session.document_mut().set_text(text, "").unwrap();
    let report = session.update().unwrap();
    assert_eq!(report.mode, IncrementalMode::FlowRelayout);
    assert_matches_fresh(&session, "<div><span></span><span>B</span></div>");

    let target = element_with_id(session.document(), "target");
    session
        .document_mut()
        .set_attribute(target, "style", "white-space:pre")
        .unwrap();
    session.update().unwrap();
    assert_matches_fresh(
        &session,
        "<div style='white-space:pre'><span></span><span> \t B</span></div>",
    );
}

#[test]
fn preformatted_text_keeps_spaces_and_hard_breaks_with_soft_wrapping_disabled() {
    let source = "<pre id=pre style='width:16px'>A  B\nC</pre>";
    let session = RenderSession::new(source, options()).unwrap();
    let pre = element_with_id(session.document(), "pre");
    let text = session.document().children(pre).unwrap()[0];
    let fragments = rarog_layout::fragments_for_dom(&session.layout().fragments, text);
    assert_eq!(fragments.len(), 2);
    assert!(fragments[0].boxes.content_box.size.width > 16.0);
    assert_eq!(
        fragments[0].text_range,
        Some(rarog_layout::TextRange::new(0, 5))
    );
}

#[test]
fn collapsing_whitespace_matches_fresh_render_when_update_falls_back() {
    let source = "<div><span id=first>A </span><span>  B</span></div>
        <div id=hidden style='display:none'>Old</div>";
    let mut session = RenderSession::new(source, options()).unwrap();
    let first = element_with_id(session.document(), "first");
    let first = session.document().children(first).unwrap()[0];
    let hidden = element_with_id(session.document(), "hidden");
    let hidden = session.document().children(hidden).unwrap()[0];
    session.document_mut().set_text(first, "").unwrap();
    session.document_mut().set_text(hidden, "New").unwrap();
    let report = session.update().unwrap();
    assert_eq!(report.mode, IncrementalMode::FullRebuild);
    assert_matches_fresh(&session, "<div><span>B</span></div>");
}

#[test]
fn html_directionality_handles_inheritance_auto_and_form_defaults() {
    let session = RenderSession::new(
        "<div dir=RTL><p id=inherited dir=bad>Latin</p>
        <p id=auto dir=auto><span dir=rtl>א</span><bdi>א</bdi><span>123 Latin</span></p>
        <p id=neutral dir=auto>123</p><bdi id=isolate>123 أ</bdi>
        <svg id=foreign dir=ltr></svg>
        <input id=tel type=tel><input id=value dir=auto value='123 א'>
        <textarea id=textarea dir=auto>Latin א</textarea></div>",
        options(),
    )
    .unwrap();
    let document = session.document();
    for (id, expected) in [
        ("inherited", Directionality::RightToLeft),
        ("auto", Directionality::LeftToRight),
        ("neutral", Directionality::LeftToRight),
        ("isolate", Directionality::RightToLeft),
        ("foreign", Directionality::RightToLeft),
        ("tel", Directionality::LeftToRight),
        ("value", Directionality::RightToLeft),
        ("textarea", Directionality::LeftToRight),
    ] {
        assert_eq!(
            document.directionality(element_with_id(document, id)),
            Some(expected),
            "{id}"
        );
    }
}

#[test]
fn vertical_flow_append_and_reparent_reflow_are_preserved() {
    let source = r#"<div id="target" style="height:20px;background:#112233"></div><div style="height:10px;background:#445566"></div>"#;
    let expected = r#"<div id="target" style="height:32px;background:#112233"></div><div style="height:10px;background:#445566"></div>"#;
    let (flow, flow_mode) = update_style(source, "height:32px;background:#112233");
    assert_eq!(flow_mode, IncrementalMode::FlowRelayout);
    assert_matches_fresh(&flow, expected);

    let mut structural = RenderSession::new(source, options()).expect("session starts");
    let target = element_with_id(structural.document(), "target");
    structural
        .document_mut()
        .append_new(target, NodeKind::Text("!".into()))
        .expect("append mutation succeeds");
    let append_report = structural.update().expect("append update succeeds");
    assert_eq!(append_report.mode, IncrementalMode::FlowRelayout);
    assert!(append_report.retained_display_list);
    assert!(!append_report.styles_rebuilt);
    assert_matches_fresh(
        &structural,
        r#"<div id="target" style="height:20px;background:#112233">!</div><div style="height:10px;background:#445566"></div>"#,
    );

    let reparent_source =
        r#"<div id="from"><span id="child">Rarog</span></div><div id="to"></div>"#;
    let reparent_expected =
        r#"<div id="from"></div><div id="to"><span id="child">Rarog</span></div>"#;
    let mut reparent = RenderSession::new(reparent_source, options()).expect("session starts");
    let child = element_with_id(reparent.document(), "child");
    let destination = element_with_id(reparent.document(), "to");
    reparent
        .document_mut()
        .append_child(destination, child)
        .expect("reparent mutation succeeds");
    let reparent_report = reparent.update().expect("reparent update succeeds");
    assert_eq!(reparent_report.mode, IncrementalMode::FlowRelayout);
    assert!(reparent_report.retained_display_list);
    assert!(!reparent_report.styles_rebuilt);
    assert_matches_fresh(&reparent, reparent_expected);

    let attach_source = r#"<div id="host"></div>"#;
    let attach_expected = r#"<div id="host"><span id="created">R</span></div>"#;
    let mut attach = RenderSession::new(attach_source, options()).expect("session starts");
    let host = element_with_id(attach.document(), "host");
    let created = attach
        .document_mut()
        .create_node(NodeKind::Element(ElementData::html("span")))
        .expect("detached element creation succeeds");
    attach
        .document_mut()
        .set_attribute(created, "id", "created")
        .expect("detached attribute mutation succeeds");
    let text = attach
        .document_mut()
        .create_node(NodeKind::Text("R".into()))
        .expect("detached text creation succeeds");
    attach
        .document_mut()
        .append_child(created, text)
        .expect("detached subtree construction succeeds");
    attach
        .document_mut()
        .append_child(host, created)
        .expect("detached subtree attachment succeeds");
    let attach_report = attach.update().expect("attach update succeeds");
    assert_eq!(attach_report.mode, IncrementalMode::FlowRelayout);
    assert!(attach_report.retained_display_list);
    assert!(!attach_report.styles_rebuilt);
    assert_matches_fresh(&attach, attach_expected);
}

#[test]
fn stylesheet_source_revalidation_matches_fresh_render() {
    let source = r#"<style id="sheet">#target { height:20px;background:#112233; }</style><div id="target"></div><div style="height:10px;background:#445566"></div>"#;
    let expected = r#"<style id="sheet">#target { height:32px;background:#778899; }</style><div id="target"></div><div style="height:10px;background:#445566"></div>"#;
    let mut session = RenderSession::new(source, options()).expect("session starts");
    let sheet = element_with_id(session.document(), "sheet");
    let text = *session
        .document()
        .children(sheet)
        .and_then(|children| children.first())
        .expect("style element contains text");
    session
        .document_mut()
        .set_text(text, "#target { height:32px;background:#778899; }")
        .expect("stylesheet mutation succeeds");

    let report = session.update().expect("stylesheet revalidation succeeds");
    assert_eq!(report.mode, IncrementalMode::FlowRelayout);
    assert!(report.retained_display_list);
    assert!(report.styles_rebuilt);
    assert_matches_fresh(&session, expected);
}

#[test]
fn structural_limits_reject_deep_and_wide_documents_before_recursive_rendering() {
    let deep = format!("{}x{}", "<div>".repeat(16), "</div>".repeat(16));
    let depth_limits = RenderLimits {
        max_dom_depth: 8,
        ..RenderLimits::default()
    };
    assert!(matches!(
        render_html_with_limits(&deep, options(), depth_limits),
        Err(RenderError::DomDepthLimitExceeded { .. })
    ));

    let wide = "<div>x</div>".repeat(32);
    let node_limits = RenderLimits {
        max_dom_nodes: 16,
        ..RenderLimits::default()
    };
    assert!(matches!(
        render_html_with_limits(&wide, options(), node_limits),
        Err(RenderError::DomNodeLimitExceeded { .. })
    ));
}

#[test]
fn mutation_growth_is_rejected_before_incremental_recursive_work() {
    let limits = RenderLimits {
        max_dom_depth: 6,
        ..RenderLimits::default()
    };
    let mut session =
        RenderSession::new_with_limits("<div id=\"target\"></div>", options(), limits)
            .expect("session starts");
    let mut parent = element_with_id(session.document(), "target");
    for _ in 0..8 {
        parent = session
            .document_mut()
            .append_new(parent, NodeKind::Element(ElementData::html("div")))
            .expect("fixture mutation succeeds");
    }

    assert!(matches!(
        session.update(),
        Err(RenderError::DomDepthLimitExceeded { .. })
    ));
}

#[test]
fn detached_mutations_do_not_force_connected_render_work() {
    let mut session = RenderSession::new(
        "<div id=\"target\" style=\"background:#112233\">x</div>",
        options(),
    )
    .expect("session starts");
    let before = session.framebuffer().stable_hash64();
    let detached = session
        .document_mut()
        .create_node(NodeKind::Element(ElementData::html("section")))
        .expect("detached node is created");
    session
        .document_mut()
        .set_attribute(detached, "class", "unused")
        .expect("detached mutation succeeds");

    let report = session.update().expect("detached update succeeds");
    assert_eq!(report.mode, IncrementalMode::Unchanged);
    assert_eq!(session.framebuffer().stable_hash64(), before);
}

#[test]
fn stylesheet_text_mutation_rebuilds_stylesheet_sources() {
    let source =
        "<style id=\"sheet\">#target { background:#112233; }</style><div id=\"target\">x</div>";
    let expected =
        "<style id=\"sheet\">#target { background:#445566; }</style><div id=\"target\">x</div>";
    let mut session = RenderSession::new(source, options()).expect("session starts");
    let sheet = element_with_id(session.document(), "sheet");
    let text = *session
        .document()
        .children(sheet)
        .and_then(|children| children.first())
        .expect("style element contains text");
    session
        .document_mut()
        .set_text(text, "#target { background:#445566; }")
        .expect("stylesheet text mutation succeeds");

    let report = session.update().expect("stylesheet update succeeds");
    assert_eq!(report.mode, IncrementalMode::PaintOnlyReuse);
    assert!(report.retained_display_list);
    assert!(report.styles_rebuilt);
    assert_matches_fresh(&session, expected);
}

#[test]
fn deterministic_incremental_sequence_matches_fresh_render() {
    let base = "<div id=\"target\" style=\"width:80px;height:20px;background:#000000\">Rarog</div>";
    let mut session = RenderSession::new(base, options()).expect("session starts");
    let target = element_with_id(session.document(), "target");

    for step in 0..24u32 {
        let width = 80 + (step % 5) * 4;
        let shade = (step * 17) & 0xff;
        let style =
            format!("width:{width}px;height:20px;background:#{shade:02x}{shade:02x}{shade:02x}");
        session
            .document_mut()
            .set_attribute(target, "style", style.clone())
            .expect("mutation succeeds");
        session.update().expect("incremental update succeeds");

        let fresh_source = format!("<div id=\"target\" style=\"{style}\">Rarog</div>");
        let fresh = render_html(&fresh_source, options()).expect("fresh render succeeds");
        assert_eq!(
            session.framebuffer().stable_hash64(),
            fresh.framebuffer.stable_hash64()
        );
        assert_eq!(session.styles().snapshot(), fresh.styles.snapshot());
        assert_eq!(
            session.layout().tree.snapshot(),
            fresh.layout.tree.snapshot()
        );
        assert_eq!(session.display_list().len(), fresh.display_list.len());
    }
}

#[test]
fn malformed_bootstrap_corpus_does_not_panic() {
    for source in [
        "",
        "<",
        "<div",
        "</div>",
        "<style>{</style>",
        "<div><span></div>",
        "<div style=\"width:NaNpx\">x</div>",
    ] {
        let _ = render_html_with_limits(source, options(), RenderLimits::default());
    }
}

#[test]
fn non_finite_viewport_is_rejected() {
    let result = render_html(
        "<div>Rarog</div>",
        RenderOptions {
            viewport: Size {
                width: f32::NAN,
                height: 90.0,
            },
            background: Color::WHITE,
        },
    );
    assert!(result.is_err());
}
