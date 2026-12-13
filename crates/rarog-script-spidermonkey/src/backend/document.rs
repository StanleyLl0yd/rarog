use super::{SpiderMonkeyRuntime, evaluate_with_deadline, evaluation_timeout};
use mozjs::jsapi::HandleValueArray;
use mozjs::jsapi::JS_GetStringLength;
use mozjs::jsval::UndefinedValue;
use mozjs::realm::AutoRealm;
use mozjs::rooted;
use mozjs::rust::wrappers2::{JS_CallFunctionName, JS_ClearPendingException, JS_GetStringCharAt};
use rarog_script::{
    DocumentScriptRuntime, MAX_DOCUMENT_CLASS_CODE_UNITS, MAX_DOCUMENT_SCRIPT_BYTES, RootedValueId,
    ScriptCompletion, ScriptError, ScriptErrorKind, ScriptRealmLimits, ScriptRuntime, ScriptSource,
};
use std::fmt::Write;
use std::time::Instant;

impl DocumentScriptRuntime for SpiderMonkeyRuntime<'_> {
    fn evaluate_document_script(
        &mut self,
        source: ScriptSource<'_>,
        initial_class: Option<&str>,
    ) -> Result<Option<String>, ScriptError> {
        source.ensure_byte_limit(MAX_DOCUMENT_SCRIPT_BYTES)?;
        let setup = class_binding_source(initial_class)?;
        let realm = self
            .create_realm(ScriptRealmLimits::try_new(MAX_DOCUMENT_SCRIPT_BYTES, 2)?)?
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
            self.finish_document(binding, started)
        })();
        self.destroy_realm(realm)?;
        result
    }
}

impl SpiderMonkeyRuntime<'_> {
    fn finish_document(
        &mut self,
        binding: RootedValueId,
        started: Instant,
    ) -> Result<Option<String>, ScriptError> {
        let state = self
            .realms
            .get(&binding.realm())
            .ok_or_else(binding_failed)?;
        let remaining = state
            .limits
            .max_evaluation_time()
            .checked_sub(started.elapsed())
            .ok_or_else(evaluation_timeout)?;
        evaluate_with_deadline(&mut self.runtime, remaining, |runtime| {
            let mut cx = AutoRealm::new_from_handle(runtime.cx(), state.global.handle());
            let value = state.require_root(binding)?;
            if !value.is_object() {
                return Err(binding_failed());
            }
            rooted!(&in(cx) let object = value.to_object());
            rooted!(&in(cx) let mut assigned = UndefinedValue());
            // SAFETY: the setup object and result stay rooted in their owning realm
            // across callback execution. Only the private setup can install finish.
            if !unsafe {
                JS_CallFunctionName(
                    &mut cx,
                    object.handle(),
                    c"finish".as_ptr(),
                    &HandleValueArray::empty(),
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
            let value = assigned.get();
            if value.is_null() {
                return Ok(None);
            }
            if !value.is_string() {
                return Err(binding_failed());
            }
            // SAFETY: the callback result holds a rooted string.
            let length = unsafe { JS_GetStringLength(value.to_string()) };
            if length > MAX_DOCUMENT_CLASS_CODE_UNITS {
                return Err(class_limit());
            }
            let mut code_units = vec![0; length];
            for (index, unit) in code_units.iter_mut().enumerate() {
                // SAFETY: the string is rooted, the index is in range, and the output is writable.
                if !unsafe { JS_GetStringCharAt(&cx, assigned.get().to_string(), index, unit) } {
                    // SAFETY: the owning thread is still in the qualification realm.
                    unsafe { JS_ClearPendingException(&cx) };
                    return Err(binding_failed());
                }
            }
            String::from_utf16(&code_units).map(Some).map_err(|_| {
                ScriptError::new(
                    ScriptErrorKind::InvalidInput,
                    "document class contains an unpaired surrogate",
                )
            })
        })
    }
}

fn class_binding_source(initial: Option<&str>) -> Result<String, ScriptError> {
    let mut literal = String::new();
    for (index, unit) in initial.unwrap_or_default().encode_utf16().enumerate() {
        if index == MAX_DOCUMENT_CLASS_CODE_UNITS {
            return Err(class_limit());
        }
        write!(&mut literal, "\\u{unit:04x}").map_err(|_| binding_failed())?;
    }
    // The setup runs before guest code and returns state that is never placed on the global.
    let binding = include_str!("document.js");
    Ok(format!(
        r#"{binding}("{literal}", {MAX_DOCUMENT_CLASS_CODE_UNITS}, {})"#,
        initial.is_some()
    ))
}

fn class_limit() -> ScriptError {
    ScriptError::new(
        ScriptErrorKind::ResourceLimit,
        "document class limit exceeded",
    )
}

fn binding_failed() -> ScriptError {
    ScriptError::new(ScriptErrorKind::Backend, "document class binding failed")
}
