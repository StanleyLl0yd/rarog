use super::{
    NavigationError, NavigationStartOutcome, View, document_base_url, has_meta_csp,
    html_ancestor_path, html_elements_from, is_same_origin_http, targets_current_context,
};
use rarog_dom::{Document, NodeId};
use rarog_types::Point;
use rarog_url::WebUrl;

const MAX_FORM_TEXT_BYTES: usize = 1024;
const MAX_FORM_DATA_BYTES: usize = 4096;
const MAX_FORM_ENTRIES: usize = 16;
const MAX_FORM_URL_BYTES: usize = 16 * 1024;

impl View {
    /// Submit a simple same-origin GET form by activating a painted button. The
    /// supplied text replaces the selected input's value for this submission.
    /// An unsupported submission leaves pending navigation intact.
    pub fn begin_painted_get_form_navigation(
        &mut self,
        submit_point: Point,
        field_id: &str,
        text: &str,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        self.begin_user_navigation(self.get_form_target(submit_point, field_id, text))
    }

    fn get_form_target(&self, submit_point: Point, field_id: &str, text: &str) -> Option<WebUrl> {
        let loaded = self.loaded.as_ref()?;
        let document_url = loaded.document_url.as_ref()?;
        let origin = self.document_origin.as_ref()?;
        let document = self.session.as_ref()?.document();
        if field_id.is_empty()
            || text.len() > MAX_FORM_TEXT_BYTES
            || loaded.has_enforcing_csp_header
            || has_meta_csp(document)
        {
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
        let (button_id, button) = path.find(|(_, element)| {
            matches!(
                element.tag_name.as_str(),
                "a" | "input" | "button" | "textarea" | "form"
            )
        })?;
        let (form_id, form) = path.find(|(_, element)| element.tag_name.as_str() == "form")?;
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
        let entries = get_form_entries(document, form_id, button_id, field_id, text, validate)?;
        let url = action.with_form_query(entries);
        (url.as_str().len() <= MAX_FORM_URL_BYTES).then_some(url)
    }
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
    field_id: &str,
    text: &str,
    validate: bool,
) -> Option<Vec<(String, String)>> {
    let mut entries = Vec::new();
    let mut remaining = MAX_FORM_DATA_BYTES;
    let mut edited = false;
    let text = text.replace(['\r', '\n'], "");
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
                } else if kind.eq_ignore_ascii_case("text") || kind.is_empty() {
                    if edited
                        || name.is_none()
                        || attrs.get("id").map(String::as_str) != Some(field_id)
                        || ["readonly", "pattern", "minlength", "maxlength", "dirname"]
                            .iter()
                            .any(|attribute| attrs.contains_key(*attribute))
                        || (validate && text.is_empty() && attrs.contains_key("required"))
                        || html_ancestor_path(document, id)
                            .any(|(_, element)| element.attributes.contains_key("inert"))
                    {
                        return None;
                    }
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
