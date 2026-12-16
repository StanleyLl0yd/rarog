use rarog_dom::NodeKind;
use rarog_engine::{
    BaseUrl, Engine, IncrementalMode, RenderOptions, RenderSession, ViewOptions, render_html,
    render_html_against,
};
use rarog_layout::fragments_for_dom;
use rarog_paint::{DisplayCommand, DisplayItemId, DisplayList, Framebuffer};
use rarog_resources::ImageResourceStore;
use rarog_types::{Color, Point, Rect, Size};

const OPTIONS: RenderOptions = RenderOptions {
    viewport: Size {
        width: 144.0,
        height: 56.0,
    },
    background: Color::WHITE,
};

fn ink(framebuffer: &Framebuffer) -> Vec<(usize, usize)> {
    let width = OPTIONS.viewport.width as usize;
    framebuffer
        .to_rgba8()
        .chunks_exact(4)
        .enumerate()
        .filter_map(|(index, pixel)| {
            (pixel[..3] != [255; 3]).then_some((index % width, index / width))
        })
        .collect()
}

#[test]
fn latin_and_cyrillic_produce_distinct_outlines_and_damage() {
    for (before, after) in [("ABCD", "WXYZ"), ("Привет", "Рарог!")] {
        let before = render_html(&format!("<p>{before}</p>"), OPTIONS).unwrap();
        let after = render_html_against(
            &format!("<p>{after}</p>"),
            OPTIONS,
            Some(&before.display_list),
        )
        .unwrap();
        let old_ink = ink(&before.framebuffer);
        let new_ink = ink(&after.framebuffer);
        for pixels in [&old_ink, &new_ink] {
            let &(x, y) = pixels.first().expect("visible glyphs");
            assert!(pixels.iter().any(|&(other_x, _)| other_x > x + 5));
            assert!(pixels.last().unwrap().1 >= y + 7);
        }
        assert_ne!(old_ink, new_ink);
        assert_ne!(
            before.display_list.snapshot(),
            after.display_list.snapshot()
        );
        assert!(!after.damage.rects.is_empty());

        let mut retained = before.framebuffer;
        retained.rasterize_damage(&after.display_list, &after.damage, OPTIONS.background);
        assert_eq!(retained.to_rgba8(), after.framebuffer.to_rgba8());
    }
}

#[test]
fn glyph_overhang_survives_clipping_and_is_removed_by_damage_replay() {
    let before = render_html("<div style='padding:16px;font-size:48px'>AЍ</div>", OPTIONS).unwrap();
    let (command, line) = before
        .display_list
        .commands()
        .iter()
        .find_map(|command| match command {
            DisplayCommand::DrawText { rect, .. } => Some((command, *rect)),
            _ => None,
        })
        .unwrap();
    let line_top = line.origin.y as usize;
    let overhang = ink(&before.framebuffer)
        .into_iter()
        .filter(|&(_, y)| (line_top - 2..line_top).contains(&y))
        .collect::<Vec<_>>();
    assert!(
        !overhang.is_empty(),
        "the accent extends above the line box"
    );

    let clip = Rect::new(0.0, line.origin.y - 2.0, OPTIONS.viewport.width, 2.0);
    let clipped = DisplayList::try_from_parts(
        (0..3)
            .map(|slot| DisplayItemId {
                source: 0,
                fragment: 0,
                slot,
            })
            .collect(),
        vec![
            DisplayCommand::PushClip { rect: clip },
            command.clone(),
            DisplayCommand::PopClip,
        ],
    )
    .unwrap();
    let mut framebuffer = Framebuffer::try_new(OPTIONS.viewport, OPTIONS.background).unwrap();
    framebuffer.rasterize(&clipped);
    assert_eq!(ink(&framebuffer), overhang);

    let mut scrolled = Framebuffer::try_new(OPTIONS.viewport, OPTIONS.background).unwrap();
    scrolled.rasterize_with_translation(
        &before.display_list,
        Point {
            x: 0.0,
            y: -clip.origin.y,
        },
    );
    assert_eq!(
        ink(&scrolled)
            .into_iter()
            .filter(|&(_, y)| y < 2)
            .collect::<Vec<_>>(),
        overhang
            .iter()
            .map(|&(x, y)| (x, y + 2 - line_top))
            .collect::<Vec<_>>()
    );

    let after = render_html_against(
        "<div style='padding:16px;font-size:48px'>AИ</div>",
        OPTIONS,
        Some(&before.display_list),
    )
    .unwrap();
    assert!(ink(&after.framebuffer).iter().all(|&(_, y)| y >= line_top));
    let mut retained = before.framebuffer;
    retained.rasterize_damage(&after.display_list, &after.damage, OPTIONS.background);
    assert_eq!(retained.to_rgba8(), after.framebuffer.to_rgba8());
}

#[test]
fn document_metadata_and_script_source_stay_out_of_the_frame() {
    let visible = render_html("<p>Rarog Рарог</p>", OPTIONS).unwrap();
    let page = render_html(
        "<head><title>Metadata</title></head><body><script>scriptSource()</script><p>Rarog Рарог</p></body>",
        OPTIONS,
    )
    .unwrap();
    assert_eq!(ink(&page.framebuffer), ink(&visible.framebuffer));
}

#[test]
fn linked_and_emphasized_text_keep_the_line_and_inherited_size() {
    let plain = render_html("<p style='font-size:24px'>A B Я</p>", OPTIONS).unwrap();
    let marked_up = render_html(
        "<p style='font-size:24px'>A \n <a href='/docs'> B </a>\t<em>Я</em></p>",
        OPTIONS,
    )
    .unwrap();
    let text_rects = marked_up
        .display_list
        .commands()
        .iter()
        .filter_map(|command| match command {
            DisplayCommand::DrawText { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(text_rects.len(), 3);
    assert!(
        text_rects
            .iter()
            .all(|rect| rect.origin.y == text_rects[0].origin.y)
    );
    assert_eq!(ink(&marked_up.framebuffer), ink(&plain.framebuffer));
}

#[test]
fn nested_mixed_size_glyphs_match_the_same_inline_siblings() {
    let nested = render_html(
        "<p>A <span><b>b </b><em style='font-size:2em'>В</em></span></p>",
        OPTIONS,
    )
    .unwrap();
    let siblings = render_html(
        "<p>A <b>b </b><em style='font-size:2em'>В</em></p>",
        OPTIONS,
    )
    .unwrap();
    assert!(!ink(&siblings.framebuffer).is_empty());
    assert_eq!(
        nested.framebuffer.to_rgba8(),
        siblings.framebuffer.to_rgba8()
    );
}

#[test]
fn inherited_pixel_size_changes_ink_and_respects_paint_clip() {
    let small = render_html("<div><span>Ra Ра</span></div>", OPTIONS).unwrap();
    let large = render_html(
        "<div style='font-size:32px'><span>Ra Ра</span></div>",
        OPTIONS,
    )
    .unwrap();
    let small_ink = ink(&small.framebuffer);
    let large_ink = ink(&large.framebuffer);
    assert!(
        large_ink.len() > small_ink.len() * 2,
        "small {} pixels, large {} pixels\n{}",
        small_ink.len(),
        large_ink.len(),
        large.display_list.snapshot(),
    );

    let command = large
        .display_list
        .commands()
        .iter()
        .find(|command| matches!(command, DisplayCommand::DrawText { .. }))
        .unwrap();
    let Some(rect) = command.bounds() else {
        panic!("expected text bounds");
    };
    let left = rect.origin.x as usize + 3;
    let top = rect.origin.y as usize + 10;
    let right = left + 10;
    let bottom = top + 8;
    let clip = Rect::new(left as f32, top as f32, 10.0, 8.0);
    let list = DisplayList::try_from_parts(
        (0..3)
            .map(|slot| DisplayItemId {
                source: 0,
                fragment: 0,
                slot,
            })
            .collect(),
        vec![
            DisplayCommand::PushClip { rect: clip },
            command.clone(),
            DisplayCommand::PopClip,
        ],
    )
    .unwrap();
    let mut framebuffer = Framebuffer::try_new(OPTIONS.viewport, OPTIONS.background).unwrap();
    framebuffer.rasterize(&list);
    let expected = large_ink
        .into_iter()
        .filter(|&(x, y)| (left..right).contains(&x) && (top..bottom).contains(&y))
        .collect::<Vec<_>>();
    assert!(!expected.is_empty());
    assert_eq!(ink(&framebuffer), expected);

    let images = ImageResourceStore::default();
    let text_id = list.command_ids()[1];
    for y in top - 1..=bottom {
        for x in left - 1..=right {
            let hit = framebuffer.painted_item_at(
                &list,
                &images,
                Point::default(),
                Point {
                    x: x as f32,
                    y: y as f32,
                },
            );
            assert_eq!(
                hit,
                expected.contains(&(x, y)).then_some(text_id),
                "pixel ({x}, {y})"
            );
        }
    }
}

#[test]
fn relative_and_point_font_sizes_match_their_pixel_equivalents() {
    let relative = render_html(
        "<div style='font-size:12PT'><p style='font-size:150%'>Rarog</p><p style='font-size:0.75EM'>Рарог</p></div>",
        OPTIONS,
    )
    .unwrap();
    let pixels = render_html(
        "<div style='font-size:16px'><p style='font-size:24px'>Rarog</p><p style='font-size:12px'>Рарог</p></div>",
        OPTIONS,
    )
    .unwrap();
    assert_eq!(ink(&relative.framebuffer), ink(&pixels.framebuffer));
    assert_eq!(
        relative.display_list.snapshot(),
        pixels.display_list.snapshot()
    );
}

#[test]
fn inherited_size_mutation_reflows_and_matches_a_fresh_render() {
    let source = "<div id='parent'><span style='font-size:125%'>Rarog Рарог</span></div>";
    let mut session = RenderSession::new(source, OPTIONS).unwrap();
    let parent = element_with_id(&session);
    let initial_height = fragments_for_dom(&session.layout().fragments, parent)[0]
        .boxes
        .content_box
        .size
        .height;
    session
        .document_mut()
        .set_attribute(parent, "style", "font-size:32px")
        .unwrap();
    assert_eq!(session.update().unwrap().mode, IncrementalMode::FullRebuild);
    let new_height = fragments_for_dom(&session.layout().fragments, parent)[0]
        .boxes
        .content_box
        .size
        .height;
    assert!(new_height > initial_height * 2.0);
    let fresh = render_html(
        "<div id='parent' style='font-size:32px'><span style='font-size:40px'>Rarog Рарог</span></div>",
        OPTIONS,
    )
    .unwrap();
    assert_eq!(
        session.framebuffer().to_rgba8(),
        fresh.framebuffer.to_rgba8()
    );
}

#[test]
fn view_scrolls_existing_glyphs_through_the_viewport_edge() {
    let engine = Engine::builder().build().unwrap();
    let mut view = engine.create_view(ViewOptions::default()).unwrap();
    view.load_html(
        "<div style='height:140px'>Rarog Рарог</div>",
        BaseUrl::about_blank(),
    )
    .unwrap();
    let (before, revision) = {
        let frame = view.render(OPTIONS.viewport).unwrap();
        (ink(frame.framebuffer), frame.display_list_revision)
    };
    assert!(!before.is_empty());
    let offset = before[before.len() / 2].1;
    view.scroll_root_by(Point {
        x: 0.0,
        y: offset as f32,
    })
    .unwrap();
    let after = view.render(OPTIONS.viewport).unwrap();
    assert_eq!(after.display_list_revision, revision);
    let expected = before
        .iter()
        .filter_map(|&(x, y)| y.checked_sub(offset).map(|y| (x, y)))
        .collect::<Vec<_>>();
    assert!(!expected.is_empty());
    assert!(expected.len() < before.len());
    assert_eq!(ink(after.framebuffer), expected);
}

#[test]
fn document_font_weight_changes_outlines_and_preserves_line_geometry() {
    let regular = render_html("<h1 style='font-weight:normal'>Ra Ра 😀</h1>", OPTIONS).unwrap();
    let semantic = render_html("<h1>Ra Ра 😀</h1>", OPTIONS).unwrap();
    let authored = render_html("<h1 style='font-weight:650'>Ra Ра 😀</h1>", OPTIONS).unwrap();
    assert!(!ink(&regular.framebuffer).is_empty());
    assert!(ink(&authored.framebuffer).len() > ink(&regular.framebuffer).len());
    assert_eq!(ink(&semantic.framebuffer), ink(&authored.framebuffer));
    let text_bounds = |list: &DisplayList| {
        list.commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::DrawText { rect, .. } => Some(*rect),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(
        text_bounds(&regular.display_list),
        text_bounds(&authored.display_list)
    );
    assert_ne!(
        regular.display_list.snapshot(),
        authored.display_list.snapshot()
    );
}

#[test]
fn inherited_font_weight_mutation_repaints_and_matches_a_fresh_render() {
    let source = "<div id='parent'><span>Rarog Рарог</span></div>";
    let mut session = RenderSession::new(source, OPTIONS).unwrap();
    let mut nodes = vec![session.document().root()];
    let parent = loop {
        let current = nodes.pop().expect("fixture has the parent element");
        let node = session.document().node(current).unwrap();
        if matches!(&node.kind, NodeKind::Element(element) if element.attributes.contains_key("id"))
        {
            break current;
        }
        nodes.extend(session.document().children(current).unwrap());
    };
    let before = session.framebuffer().to_rgba8();
    session
        .document_mut()
        .set_attribute(parent, "style", "font-weight:bold")
        .unwrap();
    assert_eq!(
        session.update().unwrap().mode,
        IncrementalMode::PaintOnlyReuse
    );
    let fresh = render_html(
        "<div id='parent' style='font-weight:bold'><span>Rarog Рарог</span></div>",
        OPTIONS,
    )
    .unwrap();
    assert_ne!(before, fresh.framebuffer.to_rgba8());
    assert_eq!(
        session.framebuffer().to_rgba8(),
        fresh.framebuffer.to_rgba8()
    );

    session
        .document_mut()
        .set_attribute(parent, "style", "font-weight:normal; font-size:12px")
        .unwrap();
    assert_eq!(session.update().unwrap().mode, IncrementalMode::FullRebuild);
    let resized = render_html(
        "<div id='parent' style='font-weight:normal; font-size:12px'><span>Rarog Рарог</span></div>",
        OPTIONS,
    )
    .unwrap();
    assert_eq!(
        session.framebuffer().to_rgba8(),
        resized.framebuffer.to_rgba8()
    );
}

#[test]
fn document_text_alignment_shifts_each_wrapped_line_and_its_pixels() {
    let render = |alignment| {
        render_html(
            &format!(
                "<div style='width:64px;padding-left:4px;text-align:{alignment}'><p>Rarog Рарог</p></div>"
            ),
            OPTIONS,
        )
        .unwrap()
    };
    let text_rects = |list: &DisplayList| {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let left = render("left");
    let original = text_rects(&left.display_list);
    let pixels = ink(&left.framebuffer);
    assert_eq!(original.len(), 2);
    assert!(!pixels.is_empty());

    for (alignment, scale) in [("CENTER", 0.5), ("right", 1.0)] {
        let aligned = render(alignment);
        let expected = original
            .iter()
            .map(|&rect| {
                let mut shifted = rect;
                shifted.origin.x += (64.0 - rect.size.width) * scale;
                shifted
            })
            .collect::<Vec<_>>();
        assert_eq!(text_rects(&aligned.display_list), expected, "{alignment}");
        let shifted_pixels = pixels
            .iter()
            .map(|&(x, y)| {
                let row = original
                    .iter()
                    .position(|rect| {
                        (rect.origin.y as usize..(rect.origin.y + rect.size.height) as usize)
                            .contains(&y)
                    })
                    .expect("painted pixel belongs to a text line");
                let offset = expected[row].origin.x - original[row].origin.x;
                (x + offset as usize, y)
            })
            .collect::<Vec<_>>();
        assert_eq!(ink(&aligned.framebuffer), shifted_pixels, "{alignment}");
    }
}

#[test]
fn aligned_inline_runs_keep_their_spacing_after_text_and_style_edits() {
    let source = "<div id='target' style='width:96px;text-align:right'>Ra<span style='display:inline;text-align:left'>Ра</span></div>";
    let mut session = RenderSession::new(source, OPTIONS).unwrap();
    let mut nodes = vec![session.document().root()];
    let target = loop {
        let current = nodes.pop().expect("fixture has the target element");
        let node = session.document().node(current).unwrap();
        if matches!(&node.kind, NodeKind::Element(element) if element.attributes.contains_key("id"))
        {
            break current;
        }
        nodes.extend(session.document().children(current).unwrap());
    };
    let text = session.document().children(target).unwrap()[0];
    let glyph_bounds = |list: &DisplayList| {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { rect, .. } => Some((rect.origin.x, rect.size.width)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        glyph_bounds(session.display_list()),
        [(72.0, 16.0), (88.0, 16.0)]
    );
    session.document_mut().set_text(text, "Rarog").unwrap();
    let update = session.update().unwrap();
    assert_eq!(update.mode, IncrementalMode::FlowRelayout);
    assert_eq!(
        glyph_bounds(session.display_list()),
        [(48.0, 40.0), (88.0, 16.0)]
    );
    let fresh = render_html(&source.replacen(">Ra<span", ">Rarog<span", 1), OPTIONS).unwrap();
    assert_eq!(
        session.framebuffer().to_rgba8(),
        fresh.framebuffer.to_rgba8()
    );

    session
        .document_mut()
        .set_attribute(target, "style", "width:96px;text-align:center")
        .unwrap();
    assert_eq!(session.update().unwrap().mode, IncrementalMode::FullRebuild);
    let fresh = render_html(
        &source
            .replacen("text-align:right", "text-align:center", 1)
            .replacen(">Ra<span", ">Rarog<span", 1),
        OPTIONS,
    )
    .unwrap();
    assert_eq!(
        glyph_bounds(session.display_list()),
        [(28.0, 40.0), (68.0, 16.0)]
    );
    assert_eq!(
        session.framebuffer().to_rgba8(),
        fresh.framebuffer.to_rgba8()
    );
}

#[test]
fn navigation_recomputes_legacy_selector_matching_for_mixed_script_text() {
    let engine = Engine::builder().build().unwrap();
    let mut view = engine.create_view(ViewOptions::default()).unwrap();
    let mut pixels = |doctype: &str, selector: &str| {
        let html = format!(
            "{doctype}<style>{selector} > span:not(.hidden) {{ font-size: 32px }}</style>\
             <div id='card' class='ready'><span>AЯ</span></div>"
        );
        view.load_html(&html, BaseUrl::about_blank()).unwrap();
        ink(view.render(OPTIONS.viewport).unwrap().framebuffer)
    };
    let small = pixels("<!doctype html>", "#missing");
    let large = pixels("<!doctype html>", "#card.ready");
    assert!(!small.is_empty() && large.len() > small.len());
    let selector = "#CARD.Ready";
    assert_eq!(pixels("", selector), large);
    assert_eq!(pixels("<!doctype html>", selector), small);
    assert_eq!(pixels("<!doctype>", selector), large);
    assert_eq!(
        pixels(
            "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'x'>",
            selector
        ),
        small
    );
}

fn element_with_id(session: &RenderSession) -> rarog_dom::NodeId {
    let mut nodes = vec![session.document().root()];
    loop {
        let current = nodes.pop().expect("fixture has the parent element");
        let node = session.document().node(current).unwrap();
        if matches!(&node.kind, NodeKind::Element(element) if element.attributes.contains_key("id"))
        {
            return current;
        }
        nodes.extend(session.document().children(current).unwrap());
    }
}

#[test]
fn legacy_ancestor_class_changes_restyle_existing_glyphs() {
    let source = "<style>#CARD.Ready > span {font-size:32px}</style>\
                  <div id='card' class='waiting'><span>AЯ</span></div>";
    let mut session = RenderSession::new(source, OPTIONS).unwrap();
    let parent = element_with_id(&session);
    let initial = ink(session.framebuffer());
    for class in ["rEADY", "waiting"] {
        session
            .document_mut()
            .set_attribute(parent, "class", class)
            .unwrap();
        session.update().unwrap();
        let fresh = render_html(&source.replace("waiting", class), OPTIONS).unwrap();
        assert_eq!(
            session.framebuffer().to_rgba8(),
            fresh.framebuffer.to_rgba8()
        );
        assert_eq!(ink(session.framebuffer()) == initial, class == "waiting");
    }
}

#[test]
fn compound_attribute_selectors_restyle_mixed_script_text_after_mutation() {
    let source = "<!doctype html><style>
          [lang|=ru] > [rel~=tag i][href^='/docs/'][href*='guide'][href$='.html']
          { font-size: 32px }
          </style>
          <div lang='ru-RU' id='section'><a rel='TAG alternate' href='/docs/guide.html'>Guide Гид</a></div>";
    let mut session = RenderSession::new(source, OPTIONS).unwrap();
    let large = ink(session.framebuffer());
    let small_page = source.replace("ru-RU", "rum");
    let small = render_html(&small_page, OPTIONS).unwrap().framebuffer;
    assert!(!ink(&small).is_empty() && large.len() > ink(&small).len());

    let section = element_with_id(&session);
    session
        .document_mut()
        .set_attribute(section, "lang", "rum")
        .unwrap();
    session.update().unwrap();
    assert_eq!(session.framebuffer().to_rgba8(), small.to_rgba8());
    session
        .document_mut()
        .set_attribute(section, "lang", "RU")
        .unwrap();
    session.update().unwrap();
    assert_eq!(ink(session.framebuffer()), large);
}

#[test]
fn hidden_subtree_leaves_layout_paint_and_accessibility_until_revealed() {
    let source =
        "<!doctype html><div>Visible Видно</div><button id='detail'>Details Подробности</button>";
    let mut session = RenderSession::new(source, OPTIONS).unwrap();
    let button = element_with_id(&session);
    let shown = session.framebuffer().to_rgba8();
    let without_button = render_html("<!doctype html><div>Visible Видно</div>", OPTIONS)
        .unwrap()
        .framebuffer
        .to_rgba8();
    assert_ne!(shown, without_button);

    // Empty and invalid keywords both select the ordinary hidden state.
    for value in ["", "false"] {
        session
            .document_mut()
            .set_attribute(button, "hidden", value)
            .unwrap();
        session.update().unwrap();
        assert!(
            session.framebuffer().to_rgba8() == without_button,
            "hidden button affected the framebuffer"
        );
        assert!(fragments_for_dom(&session.layout().fragments, button).is_empty());
        assert!(
            session
                .accessibility_snapshot()
                .unwrap()
                .tree()
                .id_for_source(button)
                .is_none()
        );
    }

    session
        .document_mut()
        .set_attribute(button, "style", "display:block")
        .unwrap();
    session.update().unwrap();
    assert!(
        session.framebuffer().to_rgba8() == shown,
        "revealed button differed from initial paint"
    );
    session
        .document_mut()
        .remove_attribute(button, "style")
        .unwrap();
    session
        .document_mut()
        .remove_attribute(button, "hidden")
        .unwrap();
    session.update().unwrap();
    assert!(
        session.framebuffer().to_rgba8() == shown,
        "revealed button differed from initial paint"
    );
    assert!(
        session
            .accessibility_snapshot()
            .unwrap()
            .tree()
            .id_for_source(button)
            .is_some()
    );
}
