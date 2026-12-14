use super::subresources::ControlEvent;
use super::{
    NavigationError, NavigationStartOutcome, View, document_base_url, has_meta_csp,
    html_ancestor_path, html_elements_from, is_same_origin_http, targets_current_context,
};
use crate::FormTextPaint;
use rarog_compositor::FrameCause;
use rarog_dom::{Document, ElementData, NodeId};
use rarog_layout::fragment_for_dom;
use rarog_paint::{ControlTextRasterizer, ControlTextSelection};
use rarog_platform::{
    KeyState, KeyValue, PlatformInputEvent, PointerAction, PointerButton, PointerButtons,
    PointerInputEvent, PointerKind, TextInputEvent,
};
use rarog_script::TextEdit;
use rarog_types::Point;
use rarog_url::WebUrl;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

const MAX_FORM_TEXT_BYTES: usize = rarog_script::MAX_TEXT_INPUT_BYTES;
const MAX_FORM_DATA_BYTES: usize = 4096;
const MAX_FORM_ENTRIES: usize = 16;
const MAX_FORM_URL_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormInputOutcome {
    Ignored,
    ValueChanged,
    CaretMoved,
    SelectionChanged,
    TextLimitExceeded,
    Submission(NavigationStartOutcome),
}

pub(super) struct FormTextInput {
    node: NodeId,
    value: String,
    caret: usize,
    anchor: usize,
    focused: bool,
    value_on_focus: String,
    composing: bool,
    drag: Option<TextDrag>,
    pointer_view_offset: Option<i32>,
}

struct TextDrag {
    pointer_id: u64,
    last_x: f32,
}

impl View {
    /// Focus the painted text input at this viewport point for the current network document.
    /// One input value is retained per document, including when the same input is refocused.
    pub fn focus_form_text_input_at(&mut self, point: Point) -> bool {
        let target = self.form_text_focus_target(point);
        self.set_form_text_focus(target)
    }

    pub(super) fn set_form_text_focus(&mut self, target: Option<(NodeId, String)>) -> bool {
        let was_focused = self
            .form_text_input
            .as_ref()
            .is_some_and(|input| input.focused);
        let focused = match (&mut self.form_text_input, target) {
            (Some(current), Some((node, _))) if current.node == node => {
                if !current.focused {
                    current.value_on_focus.clone_from(&current.value);
                }
                current.focused = true;
                true
            }
            (None, Some((node, value))) => {
                self.form_text_input = Some(FormTextInput {
                    node,
                    caret: value.len(),
                    anchor: value.len(),
                    value_on_focus: value.clone(),
                    value,
                    focused: true,
                    composing: false,
                    drag: None,
                    pointer_view_offset: None,
                });
                true
            }
            (Some(current), _) => {
                current.focused = false;
                current.composing = false;
                current.drag = None;
                false
            }
            (None, None) => false,
        };
        if focused != was_focused {
            self.request_frame(FrameCause::SceneChange);
        }
        focused
    }

    /// Return the focused control's live value, separate from its HTML value attribute.
    pub fn focused_form_text_value(&self) -> Option<&str> {
        Some(&self.focused_form_input()?.value)
    }

    /// Route keyboard focus, form editing, and link or form activation.
    pub fn handle_document_input(
        &mut self,
        event: &PlatformInputEvent,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        self.route_document_input(event, None)
    }

    /// Route trusted Host input with the runtime used for this document's deferred script.
    pub fn handle_scripted_document_input(
        &mut self,
        event: &PlatformInputEvent,
        runtime: &mut impl rarog_script::DocumentScriptRuntime,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        self.route_document_input(event, Some(runtime))
    }

    fn dispatch_blur_change(
        &mut self,
        runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> Result<(), NavigationError> {
        if let (Some(runtime), Some(input)) = (runtime, self.current_form_text_input()) {
            if !input.focused && input.value_on_focus != input.value {
                let value = input.value.clone();
                self.dispatch_control_event(input.node, runtime, ControlEvent::Change(&value))?;
            }
        }
        Ok(())
    }

    fn route_document_input(
        &mut self,
        event: &PlatformInputEvent,
        runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        if matches!(
            event,
            PlatformInputEvent::Text(TextInputEvent::CompositionStart)
        ) {
            self.cancel_keyboard_activation();
        }
        if let PlatformInputEvent::Keyboard(key) = event {
            if matches!(&key.key, KeyValue::Character(value) if value == " ")
                || matches!(&key.key, KeyValue::Named(name) if name == "Space")
            {
                return if self.space_activates_button(key) {
                    self.activate_keyboard_focus(runtime)
                } else {
                    Ok(None)
                };
            }
            if key.state == KeyState::Pressed {
                self.cancel_keyboard_activation();
            }
            if key.state == KeyState::Pressed
                && !key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.meta
            {
                if matches!(&key.key, KeyValue::Named(name) if name == "Tab") {
                    let was_focused = self.focused_form_input().is_some();
                    self.move_keyboard_focus(key.modifiers.shift);
                    if was_focused {
                        self.dispatch_blur_change(runtime)?;
                    }
                    return Ok(None);
                }
                if matches!(&key.key, KeyValue::Named(name) if name == "Enter")
                    && !key.repeat
                    && !key.modifiers.shift
                    && self.keyboard_focus.is_some()
                    && self.focused_form_input().is_none()
                {
                    return self.activate_keyboard_focus(runtime);
                }
            }
        }
        let form_dragging = |view: &Self| {
            view.form_text_input
                .as_ref()
                .is_some_and(|input| input.drag.is_some())
        };
        let was_dragging = form_dragging(self);
        let pointer_down = matches!(event, PlatformInputEvent::Pointer(pointer) if pointer.action == PointerAction::Down);
        let had_text_focus = pointer_down && self.focused_form_input().is_some();
        if let PlatformInputEvent::Pointer(pointer) = event {
            self.handle_form_input(event)?;
            if had_text_focus && self.focused_form_input().is_none() {
                self.cancel_pointer_activation();
                self.dispatch_blur_change(runtime)?;
                return self.handle_activation_pointer(pointer, None);
            }
            if was_dragging || form_dragging(self) {
                self.cancel_pointer_activation();
                return Ok(None);
            }
            return self.handle_activation_pointer(pointer, runtime);
        }
        Ok(match self.edit_form_input(event, runtime)? {
            FormInputOutcome::Submission(navigation) => Some(navigation),
            _ => None,
        })
    }

    /// Handle text-control pointer and editing events or submit its simple GET form.
    pub fn handle_form_input(
        &mut self,
        event: &PlatformInputEvent,
    ) -> Result<FormInputOutcome, NavigationError> {
        use FormInputOutcome as Outcome;
        if let PlatformInputEvent::Pointer(event) = event {
            let outcome = self.handle_form_pointer(event);
            if matches!(outcome, Outcome::CaretMoved | Outcome::SelectionChanged) {
                self.request_frame(FrameCause::SceneChange);
            }
            return Ok(outcome);
        }
        self.edit_form_input(event, None)
    }

    fn edit_form_input(
        &mut self,
        event: &PlatformInputEvent,
        runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> Result<FormInputOutcome, NavigationError> {
        use FormInputOutcome as Outcome;
        let Some(input) = self.focused_form_input() else {
            return Ok(Outcome::Ignored);
        };
        let outcome = match event {
            PlatformInputEvent::Keyboard(key)
                if key.state == KeyState::Pressed
                    && !key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.meta
                    && !input.composing =>
            {
                let KeyValue::Named(name) = &key.key else {
                    return Ok(Outcome::Ignored);
                };
                if matches!(name.as_str(), "Backspace" | "Delete") && !key.modifiers.shift {
                    let mut range = input.selection();
                    let edit = if name == "Backspace" {
                        if range.is_empty() {
                            range.start = input.previous_grapheme().unwrap_or(input.caret);
                        }
                        TextEdit::DeleteBackward
                    } else {
                        if range.is_empty() {
                            range.end = input.next_grapheme().unwrap_or(input.caret);
                        }
                        TextEdit::DeleteForward
                    };
                    if range.is_empty() {
                        return Ok(Outcome::Ignored);
                    }
                    return self.replace_form_text(input.node, range, edit, runtime);
                }
                if name == "Enter" && !key.repeat && !key.modifiers.shift {
                    let Some(button) = self.implicit_submitter(input.node) else {
                        return Ok(Outcome::Ignored);
                    };
                    return Ok(self
                        .activate_element(button, runtime)?
                        .map_or(Outcome::Ignored, Outcome::Submission));
                }
                self.form_text_input
                    .as_mut()
                    .map_or(Outcome::Ignored, |input| {
                        input.apply_edit_key(name, key.modifiers.shift)
                    })
            }
            PlatformInputEvent::Text(TextInputEvent::Commit { text }) => {
                let Some(text) = sanitize_text_input(text) else {
                    return Ok(Outcome::TextLimitExceeded);
                };
                if text.is_empty() {
                    return Ok(Outcome::Ignored);
                }
                let range = input.selection();
                if input.value.len() - range.len() + text.len() > MAX_FORM_TEXT_BYTES {
                    return Ok(Outcome::TextLimitExceeded);
                }
                return self.replace_form_text(input.node, range, TextEdit::Insert(&text), runtime);
            }
            PlatformInputEvent::Text(event) => self
                .form_text_input
                .as_mut()
                .map_or(Outcome::Ignored, |input| input.apply_text_event(event)),
            _ => Outcome::Ignored,
        };
        if matches!(outcome, Outcome::CaretMoved | Outcome::SelectionChanged) {
            if let Some(input) = &mut self.form_text_input {
                input.drag = None;
                input.pointer_view_offset = None;
            }
            self.request_frame(FrameCause::SceneChange);
        }
        Ok(outcome)
    }

    fn replace_form_text(
        &mut self,
        node: NodeId,
        range: Range<usize>,
        edit: TextEdit<'_>,
        mut runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> Result<FormInputOutcome, NavigationError> {
        if let Some(script) = runtime.as_mut() {
            if self.dispatch_control_event(node, *script, ControlEvent::BeforeInput(edit))? {
                return Ok(FormInputOutcome::Ignored);
            }
        }
        // Handlers can invalidate layout but cannot mutate the live value or selection.
        let Some(input) = self
            .form_text_input
            .as_mut()
            .filter(|input| input.node == node && input.focused)
        else {
            return Ok(FormInputOutcome::Ignored);
        };
        let start = range.start;
        let data = match edit {
            TextEdit::Insert(text) => text,
            TextEdit::DeleteBackward | TextEdit::DeleteForward => "",
        };
        input.value.replace_range(range, data);
        // A replacement may join clusters on either side of the edit.
        input.caret = match edit {
            TextEdit::Insert(text) => grapheme_offsets(&input.value)
                .find(|&offset| offset >= start + text.len())
                .unwrap_or(input.value.len()),
            TextEdit::DeleteBackward | TextEdit::DeleteForward => grapheme_offsets(&input.value)
                .take_while(|&offset| offset <= start)
                .last()
                .unwrap_or(0),
        };
        input.anchor = input.caret;
        input.drag = None;
        input.pointer_view_offset = None;
        let value = runtime.as_ref().map(|_| input.value.clone());
        self.request_frame(FrameCause::SceneChange);
        if let (Some(script), Some(value)) = (runtime, value) {
            self.dispatch_control_event(node, script, ControlEvent::Input(&value))?;
        }
        Ok(FormInputOutcome::ValueChanged)
    }

    fn handle_form_pointer(&mut self, event: &PointerInputEvent) -> FormInputOutcome {
        use FormInputOutcome as Outcome;
        if event.kind != PointerKind::Mouse || event.validate().is_err() {
            return Outcome::Ignored;
        }
        let action = event.action;
        let primary = event.button == Some(PointerButton::Primary);
        let held = event.buttons.contains(PointerButtons::PRIMARY);
        let x = event.position.x;

        if action == PointerAction::Down && primary && held {
            if let Some(input) = &mut self.form_text_input {
                if input
                    .drag
                    .as_ref()
                    .is_some_and(|drag| drag.pointer_id != event.pointer_id)
                {
                    return Outcome::Ignored;
                }
                input.drag = None;
            }
            if event.modifiers.shift
                || event.modifiers.control
                || event.modifiers.alt
                || event.modifiers.meta
            {
                return Outcome::Ignored;
            }
            if self.painted_session().is_none() {
                return Outcome::Ignored;
            }
            if self.keyboard_focus.take().is_some() {
                self.request_frame(FrameCause::SceneChange);
            }
            let point = Point {
                x,
                y: event.position.y,
            };
            let Some((node, default)) = self.form_text_focus_target(point) else {
                self.set_form_text_focus(None);
                return Outcome::Ignored;
            };
            let current = self.form_text_input.as_ref();
            if current.is_some_and(|input| input.node != node || input.composing) {
                return Outcome::Ignored;
            }
            let value = current.map_or(default.as_str(), |input| input.value.as_str());
            let Some((caret, offset)) = self.painted_form_caret(node, value, x) else {
                return Outcome::Ignored;
            };
            self.set_form_text_focus(Some((node, default)));
            let Some(input) = self.form_text_input.as_mut() else {
                return Outcome::Ignored;
            };
            input.drag = Some(TextDrag {
                pointer_id: event.pointer_id,
                last_x: x,
            });
            let outcome = if input.anchor != input.caret {
                Outcome::SelectionChanged
            } else if input.caret != caret {
                Outcome::CaretMoved
            } else {
                Outcome::Ignored
            };
            input.anchor = caret;
            input.caret = caret;
            input.pointer_view_offset = Some(offset);
            return outcome;
        }

        let Some(input) = self.form_text_input.as_ref() else {
            return Outcome::Ignored;
        };
        let Some(drag) = input
            .drag
            .as_ref()
            .filter(|drag| drag.pointer_id == event.pointer_id)
        else {
            return Outcome::Ignored;
        };
        let releasing = action == PointerAction::Up && primary;
        let moving = action == PointerAction::Move && held;
        let cancelled = matches!(action, PointerAction::Cancel | PointerAction::Leave)
            || (action == PointerAction::Move && !held);
        let caret = if (moving || releasing) && x != drag.last_x && !input.composing {
            self.focused_form_input()
                .and_then(|input| self.painted_form_caret(input.node, &input.value, x))
        } else {
            None
        };
        let Some(input) = self.form_text_input.as_mut() else {
            return Outcome::Ignored;
        };
        if releasing || cancelled {
            input.drag = None;
        } else if let (Some(_), Some(drag)) = (caret, input.drag.as_mut()) {
            drag.last_x = x;
        }
        if let Some((caret, offset)) = caret.filter(|(caret, _)| *caret != input.caret) {
            input.caret = caret;
            input.pointer_view_offset = Some(offset);
            Outcome::SelectionChanged
        } else {
            Outcome::Ignored
        }
    }

    fn painted_form_caret(&self, node: NodeId, value: &str, x: f32) -> Option<(usize, i32)> {
        let session = self.painted_session()?;
        let (selection, horizontal_offset) = if let Some(paint) = &session.controls.form_text {
            if paint.node != node || paint.value != value {
                return None;
            }
            (paint.selection, paint.horizontal_offset)
        } else {
            let document = session.document();
            let (_, element) = html_ancestor_path(document, node).next()?;
            let default = element.attributes.get("value").map_or("", String::as_str);
            if sanitize_text_input(default).as_deref() != Some(value) {
                return None;
            }
            (None, None)
        };
        let content = fragment_for_dom(&session.layout().fragments, node)?
            .boxes
            .content_box;
        if content.size.height < 1.0 {
            return None;
        }
        let fallback;
        let rasterizer = if let Some(rasterizer) = &session.form_text_rasterizer {
            rasterizer
        } else {
            fallback = ControlTextRasterizer::new().ok()?;
            &fallback
        };
        let boundaries: Vec<_> = grapheme_offsets(value).collect();
        rasterizer.caret_at_x(
            content.size.width,
            value,
            selection,
            horizontal_offset,
            &boundaries,
            x - session.viewport_translation().x - content.origin.x,
        )
    }

    fn form_text_focus_target(&self, point: Point) -> Option<(NodeId, String)> {
        self.document_url()?;
        let (node, element) = self.painted_activation_path(point)?.next()?;
        self.form_text_target(node, element)
    }

    fn form_text_target(&self, node: NodeId, element: &ElementData) -> Option<(NodeId, String)> {
        let document = self.session.as_ref()?.document();
        text_input_default(document, node, element).map(|value| (node, value))
    }

    pub(super) fn keyboard_text_target(
        &self,
        node: NodeId,
        element: &ElementData,
    ) -> Option<(NodeId, String)> {
        if self
            .form_text_input
            .as_ref()
            .is_some_and(|input| input.node != node)
        {
            return None;
        }
        self.form_text_target(node, element)
    }

    pub(super) fn keyboard_text_position(&self) -> Option<NodeId> {
        self.focused_form_input().map(|input| input.node)
    }

    pub(super) fn cancel_text_drag(&mut self) {
        if let Some(input) = &mut self.form_text_input {
            input.drag = None;
        }
    }

    fn focused_form_input(&self) -> Option<&FormTextInput> {
        let input = self
            .current_form_text_input()
            .filter(|input| input.focused)?;
        let session = self.session.as_ref()?;
        if session.dirty.through_generation() != session.document().generation()
            || self.document_subresources.presentation_pending
            || fragment_for_dom(&session.layout().fragments, input.node).is_none()
        {
            return None;
        }
        Some(input)
    }

    pub(super) fn form_text_paint(&self) -> Option<FormTextPaint> {
        let input = self.current_form_text_input()?;
        Some(FormTextPaint {
            node: input.node,
            value: input.value.clone(),
            selection: input.focused.then_some(ControlTextSelection {
                anchor: input.anchor,
                caret: input.caret,
            }),
            horizontal_offset: if input.focused {
                input.pointer_view_offset
            } else {
                None
            },
        })
    }

    fn current_form_text_input(&self) -> Option<&FormTextInput> {
        let input = self.form_text_input.as_ref()?;
        let document = self.session.as_ref()?.document();
        let (node, element) = html_ancestor_path(document, input.node).next()?;
        (node == input.node && is_editable_text_input(document, node, element)).then_some(input)
    }

    fn implicit_submitter(&self, field: NodeId) -> Option<NodeId> {
        let document = self.session.as_ref()?.document();
        let form = html_ancestor_path(document, field)
            .find(|(_, element)| element.tag_name.as_str() == "form")?;
        let button = form_elements(document, form.0)
            .skip(1)
            .find(|(_, element)| {
                let kind = element.attributes.get("type").map(String::as_str);
                match element.tag_name.as_str() {
                    "button" => kind.is_none_or(|kind| {
                        !kind.eq_ignore_ascii_case("reset") && !kind.eq_ignore_ascii_case("button")
                    }),
                    "input" => kind.is_some_and(|kind| {
                        kind.eq_ignore_ascii_case("submit") || kind.eq_ignore_ascii_case("image")
                    }),
                    _ => false,
                }
            })?;
        Some(button.0)
    }

    pub(super) fn live_form_target(
        &self,
        form: (NodeId, &ElementData),
        button: (NodeId, &ElementData),
    ) -> Option<WebUrl> {
        let document = self.session.as_ref()?.document();
        let (field, element) = form_elements(document, form.0)
            .skip(1)
            .find(|(node, element)| is_editable_text_input(document, *node, element))?;
        let input = self
            .current_form_text_input()
            .filter(|input| input.node == field);
        if input.is_some_and(|input| input.composing) {
            return None;
        }
        let default = element.attributes.get("value").map_or("", String::as_str);
        let text = input.map_or(default, |input| input.value.as_str());
        self.get_form_target(form, button, field, text)
    }

    /// Submit a simple same-origin GET form by activating a painted button. The
    /// supplied text replaces the selected input's value for this submission.
    /// An unsupported submission leaves pending navigation intact.
    pub fn begin_painted_get_form_navigation(
        &mut self,
        submit_point: Point,
        field_id: &str,
        text: &str,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        self.begin_user_navigation(self.painted_form_target(submit_point, field_id, text))
    }

    fn painted_form_target(
        &self,
        submit_point: Point,
        field_id: &str,
        text: &str,
    ) -> Option<WebUrl> {
        let document = self.session.as_ref()?.document();
        if field_id.is_empty() {
            return None;
        }

        let mut path = self.painted_activation_path(submit_point)?;
        if path.clone().any(|(_, element)| {
            matches!(
                element.tag_name.as_str(),
                "fieldset" | "datalist" | "select"
            )
        }) {
            return None;
        }
        let button = path.find(|(_, element)| {
            matches!(
                element.tag_name.as_str(),
                "a" | "input" | "button" | "textarea" | "form"
            )
        })?;
        if button.1.tag_name.as_str() != "button" {
            return None;
        }
        let form = path.find(|(_, element)| element.tag_name.as_str() == "form")?;
        let field = form_elements(document, form.0)
            .find(|(node, element)| {
                element.attributes.get("id").map(String::as_str) == Some(field_id)
                    && is_editable_text_input(document, *node, element)
            })?
            .0;
        self.get_form_target(form, button, field, text)
    }

    fn get_form_target(
        &self,
        (form_id, form): (NodeId, &ElementData),
        (button_id, button): (NodeId, &ElementData),
        field: NodeId,
        text: &str,
    ) -> Option<WebUrl> {
        let loaded = self.loaded.as_ref()?;
        let document_url = loaded.document_url.as_ref()?;
        let origin = self.document_origin.as_ref()?;
        let document = self.session.as_ref()?.document();
        if text.len() > MAX_FORM_TEXT_BYTES
            || loaded.has_enforcing_csp_header
            || has_meta_csp(document)
        {
            return None;
        }
        if button.tag_name.as_str() != "button"
            || button
                .attributes
                .get("type")
                .is_some_and(|value| !value.eq_ignore_ascii_case("submit"))
            || [
                "disabled",
                "form",
                "formaction",
                "formmethod",
                "formenctype",
                "formtarget",
                "command",
                "commandfor",
                "popovertarget",
            ]
            .iter()
            .any(|attribute| button.attributes.contains_key(*attribute))
            || form
                .attributes
                .get("method")
                .is_some_and(|value| !value.eq_ignore_ascii_case("get"))
            || form
                .attributes
                .get("accept-charset")
                .is_some_and(|value| !value.eq_ignore_ascii_case("utf-8"))
            || !targets_current_context(document, form)
            || html_ancestor_path(document, button_id).any(|(_, element)| {
                matches!(
                    element.tag_name.as_str(),
                    "fieldset" | "datalist" | "select"
                ) || element.attributes.contains_key("inert")
            })
        {
            return None;
        }

        // Explicit associations can bring controls in from outside the form subtree.
        if form.attributes.get("id").is_some_and(|id| {
            form_elements(document, document.root())
                .any(|(_, element)| element.attributes.get("form") == Some(id))
        }) {
            return None;
        }
        let action = form
            .attributes
            .get("action")
            .filter(|value| !value.is_empty());
        if action.is_some_and(|value| value.len() > MAX_FORM_URL_BYTES) {
            return None;
        }
        let action = match action {
            Some(action) => document_base_url(document, document_url)
                .join(action)
                .ok()?,
            None => document_url.clone(),
        };
        if action.as_str().len() > MAX_FORM_URL_BYTES || !is_same_origin_http(&action, origin) {
            return None;
        }
        let validate = !form.attributes.contains_key("novalidate")
            && !button.attributes.contains_key("formnovalidate");
        let entries = get_form_entries(document, form_id, button_id, field, text, validate)?;
        let url = action.with_form_query(entries);
        (url.as_str().len() <= MAX_FORM_URL_BYTES).then_some(url)
    }
}

impl FormTextInput {
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn next_grapheme(&self) -> Option<usize> {
        grapheme_offsets(&self.value).find(|&offset| offset > self.caret)
    }

    fn previous_grapheme(&self) -> Option<usize> {
        grapheme_offsets(&self.value)
            .take_while(|&offset| offset < self.caret)
            .last()
    }

    fn apply_edit_key(&mut self, name: &str, extend_selection: bool) -> FormInputOutcome {
        use FormInputOutcome as Outcome;
        let selection = self.selection();
        match name {
            "ArrowLeft" | "ArrowRight" => {
                if !extend_selection && !selection.is_empty() {
                    self.caret = if name == "ArrowLeft" {
                        selection.start
                    } else {
                        selection.end
                    };
                    self.anchor = self.caret;
                    return Outcome::SelectionChanged;
                }
                let next = if name == "ArrowLeft" {
                    self.previous_grapheme()
                } else {
                    self.next_grapheme()
                };
                let Some(next) = next else {
                    return Outcome::Ignored;
                };
                self.caret = next;
                if extend_selection {
                    Outcome::SelectionChanged
                } else {
                    self.anchor = next;
                    Outcome::CaretMoved
                }
            }
            _ => Outcome::Ignored,
        }
    }

    fn apply_text_event(&mut self, event: &TextInputEvent) -> FormInputOutcome {
        use FormInputOutcome as Outcome;
        match event {
            TextInputEvent::CompositionStart => {
                self.composing = true;
                self.drag = None;
            }
            TextInputEvent::CompositionEnd { .. } => self.composing = false,
            TextInputEvent::Commit { .. } | TextInputEvent::CompositionUpdate { .. } => {}
        }
        Outcome::Ignored
    }
}

fn grapheme_offsets(value: &str) -> impl Iterator<Item = usize> + '_ {
    value
        .grapheme_indices(true)
        .map(|(offset, _)| offset)
        .chain(std::iter::once(value.len()))
}

fn sanitize_text_input(text: &str) -> Option<String> {
    (text.len() <= MAX_FORM_TEXT_BYTES).then(|| text.replace(['\r', '\n'], ""))
}

pub(super) fn text_input_default(
    document: &Document,
    node: NodeId,
    element: &ElementData,
) -> Option<String> {
    if !is_editable_text_input(document, node, element)
        || !html_ancestor_path(document, node)
            .any(|(_, ancestor)| ancestor.tag_name.as_str() == "form")
    {
        return None;
    }
    sanitize_text_input(element.attributes.get("value").map_or("", String::as_str))
}

fn is_editable_text_input(document: &Document, node: NodeId, element: &ElementData) -> bool {
    let attrs = &element.attributes;
    element.tag_name.as_str() == "input"
        && attrs
            .get("type")
            .is_none_or(|kind| kind.is_empty() || kind.eq_ignore_ascii_case("text"))
        && attrs.get("name").is_some_and(|name| !name.is_empty())
        && [
            "disabled",
            "form",
            "readonly",
            "pattern",
            "minlength",
            "maxlength",
            "dirname",
        ]
        .iter()
        .all(|attribute| !attrs.contains_key(*attribute))
        && !html_ancestor_path(document, node).any(|(_, element)| {
            matches!(
                element.tag_name.as_str(),
                "fieldset" | "datalist" | "select"
            ) || element.attributes.contains_key("inert")
        })
}

fn form_elements(
    document: &Document,
    root: NodeId,
) -> impl Iterator<Item = (NodeId, &rarog_dom::ElementData)> {
    html_elements_from(document, root, |tag| tag == "template")
}

fn get_form_entries(
    document: &Document,
    form: NodeId,
    submitter: NodeId,
    field: NodeId,
    text: &str,
    validate: bool,
) -> Option<Vec<(String, String)>> {
    let mut entries = Vec::new();
    let mut remaining = MAX_FORM_DATA_BYTES;
    let mut edited = false;
    let text = sanitize_text_input(text)?;
    for (id, element) in form_elements(document, form).skip(1) {
        let attrs = &element.attributes;
        let tag = element.tag_name.as_str();
        if matches!(
            tag,
            "form" | "fieldset" | "datalist" | "select" | "textarea" | "object" | "noscript"
        ) || (matches!(tag, "input" | "button") && attrs.contains_key("form"))
        {
            return None;
        }
        if attrs.contains_key("disabled") {
            continue;
        }
        let name = attrs.get("name").filter(|value| !value.is_empty());
        let default_value = || attrs.get("value").map_or("", String::as_str);
        let value = match tag {
            "button" if id == submitter => default_value(),
            "input" => {
                let kind = attrs.get("type").map_or("text", String::as_str);
                if kind.eq_ignore_ascii_case("hidden") {
                    if name.is_some_and(|name| name.eq_ignore_ascii_case("_charset_")) {
                        "UTF-8"
                    } else {
                        default_value()
                    }
                } else if id == field
                    && is_editable_text_input(document, id, element)
                    && !(validate && text.is_empty() && attrs.contains_key("required"))
                {
                    edited = true;
                    &text
                } else {
                    return None;
                }
            }
            _ => continue,
        };
        let Some(name) = name else {
            continue;
        };
        if entries.len() == MAX_FORM_ENTRIES || name.len().checked_add(value.len())? > remaining {
            return None;
        }
        let name = normalize_line_breaks(name);
        let value = normalize_line_breaks(value);
        remaining = remaining.checked_sub(name.len().checked_add(value.len())?)?;
        entries.push((name, value));
    }
    edited.then_some(entries)
}

fn normalize_line_breaks(value: &str) -> String {
    if value.contains(['\r', '\n']) {
        value
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', "\r\n")
    } else {
        value.to_owned()
    }
}
