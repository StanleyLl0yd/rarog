use super::SpiderMonkeyRuntime;
use mozjs::jsapi::JS_GetStringLength;
use mozjs::jsval::UndefinedValue;
use mozjs::realm::AutoRealm;
use mozjs::rooted;
use mozjs::rust::wrappers2::{JS_ClearPendingException, JS_GetProperty, JS_GetStringCharAt};
use rarog_script::{
    DocumentScriptRuntime, MAX_DOCUMENT_CLASS_CODE_UNITS, MAX_DOCUMENT_SCRIPT_BYTES, RootedValueId,
    ScriptCompletion, ScriptError, ScriptErrorKind, ScriptRealmLimits, ScriptRuntime, ScriptSource,
};
use std::fmt::Write;

impl DocumentScriptRuntime for SpiderMonkeyRuntime<'_> {
    fn evaluate_document_script(
        &mut self,
        source: ScriptSource<'_>,
        initial_class: Option<&str>,
    ) -> Result<Option<String>, ScriptError> {
        source.ensure_byte_limit(MAX_DOCUMENT_SCRIPT_BYTES)?;
        let setup = class_binding_source(initial_class.unwrap_or_default())?;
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
            let script = self.evaluate(realm, source)?;
            if matches!(script.completion, ScriptCompletion::Throw(_)) {
                return Err(ScriptError::new(
                    ScriptErrorKind::Backend,
                    "document script threw",
                ));
            }
            self.read_class_assignment(binding)
        })();
        self.destroy_realm(realm)?;
        result
    }
}

impl SpiderMonkeyRuntime<'_> {
    fn read_class_assignment(
        &mut self,
        binding: RootedValueId,
    ) -> Result<Option<String>, ScriptError> {
        let state = self
            .realms
            .get(&binding.realm())
            .ok_or_else(binding_failed)?;
        let value = state.require_root(binding)?;
        if !value.is_object() {
            return Err(binding_failed());
        }
        let mut cx = AutoRealm::new_from_handle(self.runtime.cx(), state.global.handle());
        rooted!(&in(cx) let object = value.to_object());
        rooted!(&in(cx) let mut assigned = UndefinedValue());
        // SAFETY: this is an own data property of the private, rooted setup object.
        if !unsafe {
            JS_GetProperty(
                &mut cx,
                object.handle(),
                c"assigned".as_ptr(),
                assigned.handle_mut(),
            )
        } {
            // SAFETY: the owning thread is still in the qualification realm.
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
    }
}

fn class_binding_source(initial: &str) -> Result<String, ScriptError> {
    let mut literal = String::new();
    for (index, unit) in initial.encode_utf16().enumerate() {
        if index == MAX_DOCUMENT_CLASS_CODE_UNITS {
            return Err(class_limit());
        }
        write!(&mut literal, "\\u{unit:04x}").map_err(|_| binding_failed())?;
    }
    // The setup runs before guest code and returns state that is never placed on the global.
    Ok(format!(
        r#"(() => {{
        const state = {{ assigned: null }};
        const element = Object.create(null);
        Object.defineProperty(element, 'className', {{
            get() {{
                if (this !== element) throw new TypeError('document element receiver');
                return state.assigned ?? "{literal}";
            }},
            set(value) {{
                if (this !== element) throw new TypeError('document element receiver');
                const text = `${{value}}`;
                if (text.length > {MAX_DOCUMENT_CLASS_CODE_UNITS}) throw new RangeError('document class limit');
                state.assigned = text;
            }}
        }});
        Object.defineProperty(globalThis, 'document', {{ value: Object.freeze({{ documentElement: element }}) }});
        return state;
    }})()"#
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
