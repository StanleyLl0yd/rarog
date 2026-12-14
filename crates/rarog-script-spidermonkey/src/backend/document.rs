use super::{SpiderMonkeyRuntime, evaluate_with_deadline, evaluation_timeout};
use mozjs::jsapi::HandleValueArray;
use mozjs::jsapi::JS_GetStringLength;
use mozjs::jsval::UndefinedValue;
use mozjs::realm::AutoRealm;
use mozjs::rooted;
use mozjs::rust::IntoHandle;
use mozjs::rust::wrappers2::{
    JS_CallFunctionName, JS_ClearPendingException, JS_GetProperty, JS_GetStringCharAt,
};
use rarog_script::{
    ControlEventResult, DocumentScriptRuntime, DocumentUpdates, MAX_DOCUMENT_CLASS_CODE_UNITS,
    MAX_DOCUMENT_SCRIPT_BYTES, MAX_DOCUMENT_TITLE_CODE_UNITS, MAX_TEXT_CODE_UNITS,
    MAX_TEXT_TARGETS, RootedValueId, ScriptCompletion, ScriptEdits, ScriptError, ScriptErrorKind,
    ScriptRealmLimits, ScriptRuntime, ScriptSource, TextTarget,
};
use std::fmt::Write;
use std::time::Instant;

impl DocumentScriptRuntime for SpiderMonkeyRuntime<'_> {
    fn evaluate_document_script(
        &mut self,
        source: ScriptSource<'_>,
        initial_class: Option<&str>,
    ) -> Result<Option<String>, ScriptError> {
        self.evaluate_document_updates(source, initial_class, "")
            .map(|updates| updates.class_name)
    }

    fn evaluate_document_updates(
        &mut self,
        source: ScriptSource<'_>,
        initial_class: Option<&str>,
        initial_title: &str,
    ) -> Result<DocumentUpdates, ScriptError> {
        self.evaluate_with_text_targets(source, initial_class, initial_title, &[])
            .map(|edits| edits.document)
    }

    fn evaluate_with_text_targets(
        &mut self,
        source: ScriptSource<'_>,
        initial_class: Option<&str>,
        initial_title: &str,
        targets: &[TextTarget<'_>],
    ) -> Result<ScriptEdits, ScriptError> {
        self.clear_document();
        source.ensure_byte_limit(MAX_DOCUMENT_SCRIPT_BYTES)?;
        let setup = binding_source(initial_class, initial_title, targets)?;
        let realm = self
            .create_realm(ScriptRealmLimits::try_new(
                MAX_DOCUMENT_SCRIPT_BYTES.max(setup.len()),
                2,
            )?)?
            .id();
        let result = (|| {
            let binding = self.evaluate(
                realm,
                ScriptSource::named(&setup, "rarog-document-binding.js"),
            )?;
            let ScriptCompletion::Normal(binding) = binding.completion else {
                return Err(binding_failed());
            };
            let started = Instant::now();
            let script = self.evaluate(realm, source)?;
            if matches!(script.completion, ScriptCompletion::Throw(_)) {
                return Err(ScriptError::new(
                    ScriptErrorKind::Backend,
                    "document script threw",
                ));
            }
            self.release_root(script.completion.rooted_value())?;
            let (result, interactive) =
                self.run_event(binding, started, targets.len(), c"finish", None)?;
            if interactive {
                self.document = Some((binding, targets.len()));
            }
            Ok(result.edits)
        })();
        if self.document.is_none() {
            self.destroy_realm(realm)?;
        }
        result
    }

    fn active_document(&self) -> Option<rarog_script::RealmId> {
        self.document.map(|(binding, _)| binding.realm())
    }

    fn clear_document(&mut self) {
        if let Some((binding, _)) = self.document.take() {
            self.realms.remove(&binding.realm());
        }
    }

    fn dispatch_click(
        &mut self,
        realm: rarog_script::RealmId,
        index: usize,
    ) -> Result<ScriptEdits, ScriptError> {
        self.dispatch_control(realm, index, "click", None)
            .map(|result| result.edits)
    }

    fn dispatch_before_input(
        &mut self,
        realm: rarog_script::RealmId,
        index: usize,
        edit: rarog_script::TextEdit<'_>,
    ) -> Result<ControlEventResult, ScriptError> {
        use rarog_script::TextEdit;
        let (kind, data) = match edit {
            TextEdit::Insert(text) => ("insertText", Some(text)),
            TextEdit::DeleteBackward => ("deleteContentBackward", None),
            TextEdit::DeleteForward => ("deleteContentForward", None),
        };
        self.dispatch_control(realm, index, kind, data)
    }

    fn dispatch_input(
        &mut self,
        realm: rarog_script::RealmId,
        index: usize,
        value: &str,
    ) -> Result<ScriptEdits, ScriptError> {
        self.dispatch_control(realm, index, "input", Some(value))
            .map(|result| result.edits)
    }

    fn dispatch_submit(
        &mut self,
        realm: rarog_script::RealmId,
        index: usize,
        submitter: Option<usize>,
    ) -> Result<ControlEventResult, ScriptError> {
        if submitter.is_some_and(|slot| self.document.is_none_or(|(_, count)| slot >= count)) {
            return Err(binding_failed());
        }
        let slot = submitter.map(|slot| slot.to_string());
        self.dispatch_control(realm, index, "submit", slot.as_deref())
    }

    fn dispatch_change(
        &mut self,
        realm: rarog_script::RealmId,
        index: usize,
        value: &str,
    ) -> Result<ScriptEdits, ScriptError> {
        self.dispatch_control(realm, index, "change", Some(value))
            .map(|result| result.edits)
    }
}

impl SpiderMonkeyRuntime<'_> {
    fn dispatch_control(
        &mut self,
        realm: rarog_script::RealmId,
        index: usize,
        event: &'static str,
        input: Option<&str>,
    ) -> Result<ControlEventResult, ScriptError> {
        if input.is_some_and(|value| value.len() > rarog_script::MAX_TEXT_INPUT_BYTES) {
            return Err(binding_limit());
        }
        let (binding, count) = self
            .document
            .filter(|(active, count)| active.realm() == realm && index < *count)
            .ok_or_else(binding_failed)?;
        let key =
            std::ffi::CString::new(format!("{event}{index}")).map_err(|_| binding_failed())?;
        let result = self.run_event(binding, Instant::now(), count, &key, input);
        if !matches!(result, Ok((_, true))) {
            self.clear_document();
        }
        result.map(|(edits, _)| edits)
    }

    pub fn has_live_document(&self) -> bool {
        self.document.is_some()
    }

    fn run_event(
        &mut self,
        binding: RootedValueId,
        started: Instant,
        count: usize,
        method: &std::ffi::CStr,
        input: Option<&str>,
    ) -> Result<(ControlEventResult, bool), ScriptError> {
        let state = self
            .realms
            .get(&binding.realm())
            .ok_or_else(binding_failed)?;
        let remaining = state
            .limits
            .max_evaluation_time()
            .checked_sub(started.elapsed())
            .ok_or_else(evaluation_timeout)?;
        let budget = if method == c"finish" {
            remaining
        } else {
            remaining.min(std::time::Duration::from_millis(250))
        };
        evaluate_with_deadline(&mut self.runtime, budget, |runtime| {
            let mut cx = AutoRealm::new_from_handle(runtime.cx(), state.global.handle());
            let value = state.require_root(binding)?;
            if !value.is_object() {
                return Err(binding_failed());
            }
            rooted!(&in(cx) let object = value.to_object());
            rooted!(&in(cx) let mut assigned = UndefinedValue());
            rooted!(&in(cx) let mut argument = UndefinedValue());
            // SAFETY: the UTF-16 buffer lives through the copying call. Root the
            // resulting string before any further GC, alongside the receiver and result.
            if !unsafe {
                let args = if let Some(text) = input {
                    let units: Vec<_> = text.encode_utf16().collect();
                    let string = mozjs::rust::wrappers2::JS_NewUCStringCopyN(
                        &mut cx,
                        units.as_ptr(),
                        units.len(),
                    );
                    let Some(string) = string.as_ref() else {
                        JS_ClearPendingException(&cx);
                        return Err(binding_failed());
                    };
                    argument.set(mozjs::jsval::StringValue(string));
                    HandleValueArray::from(argument.handle().into_handle())
                } else {
                    HandleValueArray::empty()
                };
                JS_CallFunctionName(
                    &mut cx,
                    object.handle(),
                    method.as_ptr(),
                    &args,
                    assigned.handle_mut(),
                )
            } {
                // SAFETY: the owning thread is still in the qualification realm.
                unsafe { JS_ClearPendingException(&cx) };
                return Err(ScriptError::new(
                    ScriptErrorKind::Backend,
                    "document lifecycle dispatch failed",
                ));
            }
            let status = assigned.get();
            if !status.is_int32() {
                return Err(binding_failed());
            }
            // The private dispatchAt result encodes live listeners, cancellation and invocation.
            let flags = status.to_int32();
            let interactive = flags & 1 != 0;
            let default_prevented = flags & 2 != 0;
            if flags & 4 == 0 && method != c"finish" {
                return Ok((ControlEventResult::default(), interactive));
            }
            let mut read = |key: &std::ffi::CStr, limit| {
                // SAFETY: all keys identify own data properties on the private rooted object.
                if !unsafe {
                    JS_GetProperty(
                        &mut cx,
                        object.handle(),
                        key.as_ptr(),
                        assigned.handle_mut(),
                    )
                } {
                    // SAFETY: still on the owning thread in the qualification realm.
                    unsafe { JS_ClearPendingException(&cx) };
                    return Err(binding_failed());
                }
                let value = assigned.get();
                if value.is_null() {
                    return Ok(None);
                }
                if !value.is_string() {
                    return Err(binding_failed());
                }
                // SAFETY: the property result holds a rooted string.
                let length = unsafe { JS_GetStringLength(value.to_string()) };
                if length > limit {
                    return Err(binding_limit());
                }
                let mut code_units = vec![0; length];
                for (index, unit) in code_units.iter_mut().enumerate() {
                    // SAFETY: the string is rooted, the index is in range, and the output is writable.
                    if !unsafe { JS_GetStringCharAt(&cx, assigned.get().to_string(), index, unit) }
                    {
                        // SAFETY: the owning thread is still in the qualification realm.
                        unsafe { JS_ClearPendingException(&cx) };
                        return Err(binding_failed());
                    }
                }
                String::from_utf16(&code_units).map(Some).map_err(|_| {
                    ScriptError::new(
                        ScriptErrorKind::InvalidInput,
                        "document value contains an unpaired surrogate",
                    )
                })
            };
            let mut elements = Vec::new();
            for index in 0..count {
                let key = |prefix: &str| {
                    std::ffi::CString::new(format!("{prefix}{index}")).map_err(|_| binding_failed())
                };
                let text = read(&key("text")?, MAX_TEXT_CODE_UNITS)?;
                let class_name = read(&key("class")?, MAX_DOCUMENT_CLASS_CODE_UNITS)?;
                if text.is_some() || class_name.is_some() {
                    elements.push(rarog_script::ElementEdit {
                        index,
                        text,
                        class_name,
                    });
                }
            }
            Ok((
                ControlEventResult {
                    default_prevented,
                    edits: ScriptEdits {
                        elements,
                        document: DocumentUpdates {
                            class_name: read(c"assigned", MAX_DOCUMENT_CLASS_CODE_UNITS)?,
                            title: read(c"title", MAX_DOCUMENT_TITLE_CODE_UNITS)?,
                        },
                    },
                },
                interactive,
            ))
        })
    }
}

fn literal(value: &str, limit: usize) -> Result<String, ScriptError> {
    let mut literal = String::new();
    for (index, unit) in value.encode_utf16().enumerate() {
        if index == limit {
            return Err(binding_limit());
        }
        write!(&mut literal, "\\u{unit:04x}").map_err(|_| binding_failed())?;
    }
    Ok(literal)
}

fn binding_source(
    initial: Option<&str>,
    title: &str,
    targets: &[TextTarget<'_>],
) -> Result<String, ScriptError> {
    let class = literal(initial.unwrap_or_default(), MAX_DOCUMENT_CLASS_CODE_UNITS)?;
    let title = literal(title, MAX_DOCUMENT_TITLE_CODE_UNITS)?;
    if targets.len() > MAX_TEXT_TARGETS {
        return Err(binding_limit());
    }
    let mut entries = String::new();
    let mut remaining = MAX_TEXT_CODE_UNITS;
    for target in targets {
        let id = literal(target.id, remaining)?;
        remaining -= target.id.encode_utf16().count();
        let text = literal(target.text, remaining)?;
        remaining -= target.text.encode_utf16().count();
        let classes = match target.class_name {
            Some(value) => {
                let escaped = literal(value, remaining)?;
                remaining -= value.encode_utf16().count();
                format!(r#""{escaped}""#)
            }
            None => "null".to_owned(),
        };
        let (event, initial) = match &target.kind {
            rarog_script::TargetKind::Form => ("submit", String::new()),
            rarog_script::TargetKind::Submitter => ("submitter", String::new()),
            rarog_script::TargetKind::Button => ("click", String::new()),
            rarog_script::TargetKind::Text => ("", String::new()),
            rarog_script::TargetKind::TextInput(value) => {
                if value.len() > rarog_script::MAX_TEXT_INPUT_BYTES {
                    return Err(binding_limit());
                }
                let escaped = literal(value, remaining)?;
                remaining -= value.encode_utf16().count();
                ("input", escaped)
            }
        };
        write!(
            entries,
            r#"["{id}","{text}",{classes},"{event}","{initial}"],"#
        )
        .map_err(|_| binding_failed())?;
    }
    // The setup runs before guest code and returns state that is never placed on the global.
    let binding = include_str!("document.js");
    Ok(format!(
        r#"{binding}("{class}", {MAX_DOCUMENT_CLASS_CODE_UNITS}, {}, "{title}", {MAX_DOCUMENT_TITLE_CODE_UNITS}, [{entries}], {MAX_TEXT_CODE_UNITS})"#,
        initial.is_some()
    ))
}

fn binding_limit() -> ScriptError {
    ScriptError::new(
        ScriptErrorKind::ResourceLimit,
        "document binding limit exceeded",
    )
}

fn binding_failed() -> ScriptError {
    ScriptError::new(ScriptErrorKind::Backend, "document binding failed")
}
