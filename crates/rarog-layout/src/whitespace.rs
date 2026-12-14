use std::collections::BTreeMap;

use rarog_css::WhiteSpace;
use rarog_dom::{Document, NodeKind};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    LayoutNode, LayoutNodeId, LayoutNodeKind, TextRange, TextRun,
    fragmenting_inline_box_is_supported, fragmenting_inline_text_stream, intrinsic_sizes_for_node,
};

#[derive(Default)]
struct InlineWhitespace {
    has_content: bool,
    trailing_space: Option<LayoutNodeId>,
}

#[derive(Default)]
struct CollapsedText {
    text: String,
    source_ranges: Vec<TextRange>,
}

fn is_collapsible(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r')
}

pub(super) fn normalize(root: &mut LayoutNode, document: &Document) {
    let mut text = BTreeMap::new();
    collect_block_text(root, document, &mut text);
    apply_text(root, &mut text);
}

fn collect_block_text(
    node: &LayoutNode,
    document: &Document,
    output: &mut BTreeMap<LayoutNodeId, CollapsedText>,
) {
    let mut whitespace = InlineWhitespace::default();
    for child in &node.children {
        collect_inline_text(child, document, &mut whitespace, output);
    }
    whitespace.finish(output);
}

fn collect_inline_text(
    node: &LayoutNode,
    document: &Document,
    whitespace: &mut InlineWhitespace,
    output: &mut BTreeMap<LayoutNodeId, CollapsedText>,
) {
    match &node.kind {
        LayoutNodeKind::Text(_) => {
            let Some(NodeKind::Text(source)) = node
                .dom_node
                .and_then(|id| document.node(id))
                .map(|node| &node.kind)
            else {
                return;
            };
            if node.style.white_space == WhiteSpace::Normal {
                let mut collapsed = CollapsedText::default();
                let mut offset = 0;
                for grapheme in source.graphemes(true) {
                    let end = offset + grapheme.chars().count();
                    for character in grapheme.chars() {
                        if is_collapsible(character) {
                            if !whitespace.has_content || whitespace.trailing_space.is_some() {
                                continue;
                            }
                            collapsed.text.push(' ');
                            whitespace.trailing_space = Some(node.id);
                        } else {
                            collapsed.text.push(character);
                            whitespace.has_content = true;
                            whitespace.trailing_space = None;
                        }
                        collapsed.source_ranges.push(TextRange::new(offset, end));
                    }
                    offset = end;
                }
                if collapsed.text == *source {
                    collapsed.source_ranges = Vec::new();
                }
                output.insert(node.id, collapsed);
            } else if !source.is_empty() {
                whitespace.has_content = !source.ends_with(['\r', '\n']);
                whitespace.trailing_space = None;
            }
        }
        LayoutNodeKind::Box if node.style.display_inline => {
            if let Some(stream) = fragmenting_inline_text_stream(node) {
                for leaf in stream.leaves {
                    collect_inline_text(leaf.text_node, document, whitespace, output);
                }
            } else if !node.children.is_empty() || !fragmenting_inline_box_is_supported(node, false)
            {
                // Atomic inline boxes occupy a position in the outer text flow.
                whitespace.has_content = true;
                whitespace.trailing_space = None;
                collect_block_text(node, document, output);
            }
        }
        LayoutNodeKind::Box | LayoutNodeKind::Root => {
            whitespace.finish(output);
            collect_block_text(node, document, output);
        }
    }
}

impl InlineWhitespace {
    fn finish(&mut self, output: &mut BTreeMap<LayoutNodeId, CollapsedText>) {
        if let Some(text) = self
            .trailing_space
            .take()
            .and_then(|id| output.get_mut(&id))
        {
            text.text.pop();
            text.source_ranges.pop();
        }
        self.has_content = false;
    }
}

fn apply_text(node: &mut LayoutNode, output: &mut BTreeMap<LayoutNodeId, CollapsedText>) -> bool {
    let mut changed = false;
    for child in &mut node.children {
        changed |= apply_text(child, output);
    }
    if let LayoutNodeKind::Text(run) = &mut node.kind {
        if let Some(CollapsedText {
            text,
            source_ranges,
        }) = output.remove(&node.id)
        {
            let source_ranges = (!source_ranges.is_empty()).then_some(source_ranges);
            if run.text != text {
                *run = TextRun::with_font_size(text, node.style.font_size);
                changed = true;
            }
            node.source_text_ranges = source_ranges;
        }
    }
    if changed {
        node.intrinsic = intrinsic_sizes_for_node(&node.kind, node.style, &node.children);
    }
    changed
}
