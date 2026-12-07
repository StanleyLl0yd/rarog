use super::{
    NavigationError, NavigationStartOutcome, View, document_base_url, has_meta_csp,
    html_ancestor_path, html_elements_from, is_same_origin_http, targets_current_context,
};
use crate::FormTextPaint;
use rarog_compositor::FrameCause;
use rarog_dom::{Document, ElementData, NodeId};
use rarog_layout::fragment_for_dom;
use rarog_platform::{KeyState, KeyValue, PlatformInputEvent, TextInputEvent};
use rarog_types::Point;
use rarog_url::WebUrl;
use unicode_segmentation::UnicodeSegmentation;

const MAX_FORM_TEXT_BYTES: usize = 1024;
const MAX_FORM_DATA_BYTES: usize = 4096;
const MAX_FORM_ENTRIES: usize = 16;
const MAX_FORM_URL_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormInputOutcome {
    Ignored,
    ValueChanged,
    CaretMoved,
    TextLimitExceeded,
    Submission(NavigationStartOutcome),
}

pub(super) struct FormTextInput {
    node: NodeId,
    value: String,
    caret: usize,
    focused: bool,
    composing: bool,
}

impl View {
    /// Focus the painted text input at this viewport point for the current network document.
    /// One input value is retained per document, including when the same input is refocused.
    pub fn focus_form_text_input_at(&mut self, point: Point) -> bool {
        let target = self.form_text_focus_target(point);
        let was_focused = self
            .form_text_input
            .as_ref()
            .is_some_and(|input| input.focused);
        let focused = match (&mut self.form_text_input, target) {
            (Some(current), Some((node, _))) if current.node == node => {
                current.focused = true;
                true
            }
            (None, Some((node, value))) => {
                self.form_text_input = Some(FormTextInput {
                    node,
                    caret: value.len(),
                    value,
                    focused: true,
                    composing: false,
                });
                true
            }
            (Some(current), _) => {
                current.focused = false;
                current.composing = false;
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

    /// Edit the focused value or submit its simple GET form on an unmodified Enter press.
    pub fn handle_form_input(
        &mut self,
        event: &PlatformInputEvent,
    ) -> Result<FormInputOutcome, NavigationError> {
        use FormInputOutcome as Outcome;
        let Some(input) = self.focused_form_input() else {
            return Ok(Outcome::Ignored);
        };
        let outcome = match event {
            PlatformInputEvent::Keyboard(key)
                if key.state == KeyState::Pressed
                    && !key.modifiers.shift
                    && !key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.meta
                    && !input.composing =>
            {
                let KeyValue::Named(name) = &key.key else {
                    return Ok(Outcome::Ignored);
                };
                if name == "Enter" && !key.repeat {
                    let url = self.implicit_form_target(input.node, &input.value);
                    return Ok(self
                        .begin_user_navigation(url)?
                        .map_or(Outcome::Ignored, Outcome::Submission));
                }
                self.form_text_input
                    .as_mut()
                    .map_or(Outcome::Ignored, |input| input.apply_edit_key(name))
            }
            PlatformInputEvent::Text(event) => self
                .form_text_input
                .as_mut()
                .map_or(Outcome::Ignored, |input| input.apply_text_event(event)),
            _ => Outcome::Ignored,
        };
        if matches!(outcome, Outcome::ValueChanged | Outcome::CaretMoved) {
            self.request_frame(FrameCause::SceneChange);
        }
        Ok(outcome)
    }

    fn form_text_focus_target(&self, point: Point) -> Option<(NodeId, String)> {
        self.document_url()?;
        let document = self.session.as_ref()?.document();
        let (node, element) = self.painted_activation_path(point)?.next()?;
        if !is_editable_text_input(document, node, element)
            || !html_ancestor_path(document, node)
                .any(|(_, ancestor)| ancestor.tag_name.as_str() == "form")
        {
            return None;
        }
        let default = element.attributes.get("value").map_or("", String::as_str);
        let value = sanitize_text_input(default)?;
        Some((node, value))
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
            caret: input.focused.then_some(input.caret),
        })
    }

    fn current_form_text_input(&self) -> Option<&FormTextInput> {
        let input = self.form_text_input.as_ref()?;
        let document = self.session.as_ref()?.document();
        let (node, element) = html_ancestor_path(document, input.node).next()?;
        (node == input.node && is_editable_text_input(document, node, element)).then_some(input)
    }

    fn implicit_form_target(&self, field: NodeId, text: &str) -> Option<WebUrl> {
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
    fn apply_edit_key(&mut self, name: &str) -> FormInputOutcome {
        use FormInputOutcome as Outcome;
        match name {
            "ArrowLeft" | "Backspace" => {
                let Some(start) = grapheme_offsets(&self.value)
                    .take_while(|&offset| offset < self.caret)
                    .last()
                else {
                    return Outcome::Ignored;
                };
                if name == "ArrowLeft" {
                    self.caret = start;
                    return Outcome::CaretMoved;
                }
                self.value.replace_range(start..self.caret, "");
                // Deletion can join the clusters on either side of the removed text.
                self.caret = grapheme_offsets(&self.value)
                    .take_while(|&offset| offset <= start)
                    .last()
                    .unwrap_or(0);
                Outcome::ValueChanged
            }
            "ArrowRight" => {
                let Some(end) = grapheme_offsets(&self.value).find(|&offset| offset > self.caret)
                else {
                    return Outcome::Ignored;
                };
                self.caret = end;
                Outcome::CaretMoved
            }
            _ => Outcome::Ignored,
        }
    }

    fn apply_text_event(&mut self, event: &TextInputEvent) -> FormInputOutcome {
        use FormInputOutcome as Outcome;
        match event {
            TextInputEvent::CompositionStart => self.composing = true,
            TextInputEvent::CompositionEnd { .. } => self.composing = false,
            TextInputEvent::Commit { text } => {
                let Some(text) = sanitize_text_input(text) else {
                    return Outcome::TextLimitExceeded;
                };
                if self.value.len() + text.len() > MAX_FORM_TEXT_BYTES {
                    return Outcome::TextLimitExceeded;
                }
                if !text.is_empty() {
                    self.value.insert_str(self.caret, &text);
                    let inserted_end = self.caret + text.len();
                    // Inserted text can join the following cluster.
                    self.caret = grapheme_offsets(&self.value)
                        .find(|&offset| offset >= inserted_end)
                        .unwrap_or(self.value.len());
                    return Outcome::ValueChanged;
                }
            }
            TextInputEvent::CompositionUpdate { .. } => {}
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
