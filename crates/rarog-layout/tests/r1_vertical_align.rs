use rarog_dom::{Document, ElementData, NodeId, NodeKind};
use rarog_layout::{fragment_for_dom, fragments_for_dom, layout_document};
use rarog_types::Size;
use std::collections::BTreeMap;

fn append_box(document: &mut Document, parent: NodeId, style: &str) -> NodeId {
    let mut attributes = BTreeMap::new();
    if !style.is_empty() {
        attributes.insert("style".into(), style.into());
    }
    document
        .append_new(
            parent,
            NodeKind::Element(ElementData::html("span").with_attributes(attributes)),
        )
        .unwrap()
}

fn append_text(document: &mut Document, parent: NodeId, text: &str) -> NodeId {
    document
        .append_new(parent, NodeKind::Text(text.into()))
        .unwrap()
}

fn host(document: &mut Document) -> NodeId {
    let root = document.root();
    append_box(document, root, "display:block")
}

fn layout(document: &Document) -> rarog_layout::LayoutOutput {
    layout_document(
        document,
        Size {
            width: 120.0,
            height: 200.0,
        },
    )
}

#[test]
fn default_atomic_inline_baseline_aligns_with_text_baseline() {
    let mut document = Document::new();
    let host = host(&mut document);
    let text = append_text(&mut document, host, "a");
    let inline = append_box(&mut document, host, "display:inline;width:20px;height:10px");
    let block = append_box(&mut document, host, "display:block;height:10px");

    let output = layout(&document);
    let text = fragments_for_dom(&output.fragments, text);
    let inline = fragment_for_dom(&output.fragments, inline).unwrap();
    let block = fragment_for_dom(&output.fragments, block).unwrap();

    assert_eq!(text[0].boxes.content_box.origin.y, 0.0);
    assert_eq!(inline.boxes.margin_box.origin.y, 4.0);
    assert_eq!(block.boxes.border_box.origin.y, 18.0);
}

#[test]
fn tall_baseline_box_raises_text_and_expands_the_line() {
    let mut document = Document::new();
    let host = host(&mut document);
    let text = append_text(&mut document, host, "a");
    let inline = append_box(&mut document, host, "display:inline;width:20px;height:30px");
    let block = append_box(&mut document, host, "display:block;height:10px");

    let output = layout(&document);
    let text = fragments_for_dom(&output.fragments, text);
    let inline = fragment_for_dom(&output.fragments, inline).unwrap();
    let block = fragment_for_dom(&output.fragments, block).unwrap();

    assert_eq!(inline.boxes.margin_box.origin.y, 0.0);
    assert_eq!(text[0].boxes.content_box.origin.y, 16.0);
    assert_eq!(block.boxes.border_box.origin.y, 34.0);
}

#[test]
fn mixed_sizes_share_a_baseline_inside_a_nested_inline_stream() {
    let mut document = Document::new();
    let host = host(&mut document);
    let sibling = append_text(&mut document, host, "A ");
    let outer = append_box(&mut document, host, "display:inline");
    let small = append_box(&mut document, outer, "display:inline;background:yellow");
    let small_text = append_text(&mut document, small, "b ");
    let large = append_box(&mut document, outer, "display:inline;font-size:2em");
    let large_text = append_text(&mut document, large, "В");
    let following = append_box(&mut document, host, "display:block;height:10px");

    let output = layout(&document);
    for node in [sibling, small_text, large_text] {
        let fragment = fragment_for_dom(&output.fragments, node).unwrap();
        let baseline = fragment.text.as_ref().unwrap().baseline;
        assert_eq!(fragment.boxes.content_box.origin.y + baseline, 28.0);
    }
    let small = fragment_for_dom(&output.fragments, small).unwrap();
    assert_eq!(small.boxes.border_box.origin.y, 14.0);
    assert_eq!(small.boxes.border_box.size.height, 18.0);
    let following = fragment_for_dom(&output.fragments, following).unwrap();
    assert_eq!(following.boxes.border_box.origin.y, 36.0);
}

#[test]
fn vertical_align_top_uses_the_line_top() {
    let mut document = Document::new();
    let host = host(&mut document);
    let text = append_text(&mut document, host, "a");
    let inline = append_box(
        &mut document,
        host,
        "display:inline;width:20px;height:30px;vertical-align:top",
    );
    let block = append_box(&mut document, host, "display:block;height:10px");

    let output = layout(&document);
    let text = fragments_for_dom(&output.fragments, text);
    let inline = fragment_for_dom(&output.fragments, inline).unwrap();
    let block = fragment_for_dom(&output.fragments, block).unwrap();

    assert_eq!(text[0].boxes.content_box.origin.y, 0.0);
    assert_eq!(inline.boxes.margin_box.origin.y, 0.0);
    assert_eq!(block.boxes.border_box.origin.y, 30.0);
}

#[test]
fn vertical_align_bottom_uses_the_line_bottom() {
    let mut document = Document::new();
    let host = host(&mut document);
    append_text(&mut document, host, "a");
    let inline = append_box(
        &mut document,
        host,
        "display:inline;width:20px;height:10px;vertical-align:bottom",
    );
    let block = append_box(&mut document, host, "display:block;height:10px");

    let output = layout(&document);
    let inline = fragment_for_dom(&output.fragments, inline).unwrap();
    let block = fragment_for_dom(&output.fragments, block).unwrap();

    assert_eq!(inline.boxes.margin_box.origin.y, 8.0);
    assert_eq!(block.boxes.border_box.origin.y, 18.0);
}
