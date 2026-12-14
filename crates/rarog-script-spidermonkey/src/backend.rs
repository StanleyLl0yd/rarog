use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::marker::PhantomData;
use std::ptr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use mozjs::gc::RootedTraceableBox;
use mozjs::jsapi::{Heap, JSContext, JSObject, OnNewGlobalHookOption};
use mozjs::jsval::{JSVal, UndefinedValue};
use mozjs::realm::AutoRealm;
use mozjs::rooted;
use mozjs::rust::wrappers2::{
    JS_AddInterruptCallback, JS_ClearPendingException, JS_NewGlobalObject,
};
use mozjs::rust::{
    CompileOptionsWrapper, JSEngine, RealmOptions, Runtime, SIMPLE_GLOBAL_CLASS,
    error_info_from_exception_stack_safe, evaluate_script,
};
use rarog_script::{
    EvaluationOutcome, RealmId, RealmIdAllocator, RootedValueId, RootedValueIdAllocator,
    ScriptCompletion, ScriptError, ScriptErrorKind, ScriptException, ScriptRealm,
    ScriptRealmLimits, ScriptRuntime, ScriptSource,
};

mod document;

type PersistentObject = RootedTraceableBox<Heap<*mut JSObject>>;
type PersistentValue = RootedTraceableBox<Heap<JSVal>>;

thread_local! {
    // mozjs supports one live Runtime per JS thread.
    static EVALUATION_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

struct ActiveEvaluation;

impl Drop for ActiveEvaluation {
    fn drop(&mut self) {
        EVALUATION_DEADLINE.set(None);
    }
}

fn evaluation_expired() -> bool {
    EVALUATION_DEADLINE
        .try_with(|deadline| deadline.get().is_some_and(|end| Instant::now() >= end))
        .unwrap_or(false)
}

extern "C" fn check_evaluation_deadline(_context: *mut JSContext) -> bool {
    !evaluation_expired()
}

fn evaluate_with_deadline<T>(
    runtime: &mut Runtime,
    budget: Duration,
    evaluate: impl FnOnce(&mut Runtime) -> Result<T, ScriptError>,
) -> Result<T, ScriptError> {
    let deadline = Instant::now().checked_add(budget).ok_or_else(|| {
        ScriptError::new(
            ScriptErrorKind::InvalidInput,
            "script evaluation deadline is out of range",
        )
    })?;
    let context = runtime.thread_safe_js_context();
    thread::scope(|scope| {
        let (done, completion) = mpsc::channel::<()>();
        // Join before returning so an old watchdog cannot interrupt a later evaluation.
        thread::Builder::new()
            .name("rarog-js-deadline".into())
            .spawn_scoped(scope, move || {
                let mut wait = deadline.saturating_duration_since(Instant::now());
                while completion.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
                    context.request_interrupt_callback();
                    // SpiderMonkey can retry user callbacks while reporting an exception.
                    wait = Duration::from_millis(10);
                }
            })
            .map_err(|error| {
                ScriptError::new(
                    ScriptErrorKind::Backend,
                    format!("could not start script deadline watchdog: {error}"),
                )
            })?;
        EVALUATION_DEADLINE.set(Some(deadline));
        let _active = ActiveEvaluation;
        let result = if evaluation_expired() {
            Err(evaluation_timeout())
        } else {
            evaluate(runtime)
        };
        let expired = evaluation_expired();
        drop(done);
        if expired {
            // SAFETY: this is the current thread's live context, after evaluation has unwound.
            unsafe { JS_ClearPendingException(runtime.cx_no_gc()) };
            Err(evaluation_timeout())
        } else {
            result
        }
    })
}

fn evaluation_timeout() -> ScriptError {
    ScriptError::new(
        ScriptErrorKind::ResourceLimit,
        "script evaluation time limit exceeded",
    )
}

pub struct SpiderMonkeyEngine {
    engine: JSEngine,
}

impl SpiderMonkeyEngine {
    pub fn initialize() -> Result<Self, ScriptError> {
        JSEngine::init()
            .map(|engine| Self { engine })
            .map_err(|error| {
                ScriptError::new(
                    ScriptErrorKind::Backend,
                    format!("failed to initialize SpiderMonkey: {error:?}"),
                )
            })
    }

    pub fn create_runtime(&self) -> Result<SpiderMonkeyRuntime<'_>, ScriptError> {
        let realm_ids = RealmIdAllocator::new()?;
        let runtime = Runtime::new(self.engine.handle());
        // SAFETY: the live context belongs to this thread. The callback reads only thread-local time.
        if !unsafe { JS_AddInterruptCallback(runtime.cx_no_gc(), Some(check_evaluation_deadline)) }
        {
            return Err(ScriptError::new(
                ScriptErrorKind::Backend,
                "SpiderMonkey could not register an evaluation interrupt callback",
            ));
        }
        Ok(SpiderMonkeyRuntime {
            realms: BTreeMap::new(),
            runtime,
            realm_ids,
            document: None,
            _engine: PhantomData,
        })
    }
}

struct RealmState {
    limits: ScriptRealmLimits,
    global: PersistentObject,
    root_ids: RootedValueIdAllocator,
    roots: BTreeMap<RootedValueId, PersistentValue>,
}

impl RealmState {
    fn ensure_root_capacity(&self) -> Result<(), ScriptError> {
        if self.roots.len() >= self.limits.max_rooted_values() {
            Err(ScriptError::new(
                ScriptErrorKind::ResourceLimit,
                "script rooted-value limit exceeded",
            ))
        } else {
            Ok(())
        }
    }

    fn store_root(&mut self, value: JSVal) -> Result<RootedValueId, ScriptError> {
        self.ensure_root_capacity()?;
        let id = self.root_ids.allocate()?;
        let root = RootedTraceableBox::from_box(Heap::boxed(value));
        self.roots.insert(id, root);
        Ok(id)
    }

    fn require_root(&self, value: RootedValueId) -> Result<JSVal, ScriptError> {
        self.roots
            .get(&value)
            .map(|root| root.get())
            .ok_or_else(|| {
                ScriptError::new(
                    ScriptErrorKind::InvalidRoot,
                    "script rooted value is not live",
                )
            })
    }
}

pub struct SpiderMonkeyRuntime<'engine> {
    realms: BTreeMap<RealmId, RealmState>,
    runtime: Runtime,
    realm_ids: RealmIdAllocator,
    document: Option<(RootedValueId, usize)>,
    _engine: PhantomData<&'engine SpiderMonkeyEngine>,
}

impl SpiderMonkeyRuntime<'_> {
    fn state(&self, realm: RealmId) -> Result<&RealmState, ScriptError> {
        self.realms.get(&realm).ok_or_else(|| {
            ScriptError::new(ScriptErrorKind::InvalidRealm, "script realm is not live")
        })
    }

    fn state_mut(&mut self, realm: RealmId) -> Result<&mut RealmState, ScriptError> {
        self.realms.get_mut(&realm).ok_or_else(|| {
            ScriptError::new(ScriptErrorKind::InvalidRealm, "script realm is not live")
        })
    }

    fn source_filename(source: ScriptSource<'_>) -> Result<CString, ScriptError> {
        CString::new(source.name().unwrap_or("inline.js")).map_err(|_| {
            ScriptError::new(
                ScriptErrorKind::InvalidInput,
                "script source name must not contain NUL bytes",
            )
        })
    }
}

impl ScriptRuntime for SpiderMonkeyRuntime<'_> {
    fn create_realm(&mut self, limits: ScriptRealmLimits) -> Result<ScriptRealm, ScriptError> {
        let realm = self.realm_ids.allocate()?;
        let options = RealmOptions::default();
        let runtime = &mut self.runtime;
        rooted!(&in(runtime.cx()) let global = unsafe {
            // SAFETY: the runtime owns a live JSContext, the global class is static, and
            // RealmOptions stays alive for the duration of JS_NewGlobalObject.
            JS_NewGlobalObject(
                runtime.cx(),
                &SIMPLE_GLOBAL_CLASS,
                ptr::null_mut(),
                OnNewGlobalHookOption::FireOnNewGlobalHook,
                &*options,
            )
        });
        let global_ptr = global.get();
        if global_ptr.is_null() {
            return Err(ScriptError::new(
                ScriptErrorKind::Backend,
                "SpiderMonkey failed to create a global object",
            ));
        }
        let global = RootedTraceableBox::from_box(Heap::boxed(global_ptr));
        let root_ids = RootedValueIdAllocator::new(realm)?;
        self.realms.insert(
            realm,
            RealmState {
                limits,
                global,
                root_ids,
                roots: BTreeMap::new(),
            },
        );
        Ok(ScriptRealm::new(realm))
    }

    fn evaluate(
        &mut self,
        realm: RealmId,
        source: ScriptSource<'_>,
    ) -> Result<EvaluationOutcome, ScriptError> {
        let limit = self.state(realm)?.limits.max_source_bytes();
        source.ensure_byte_limit(limit)?;
        let filename = Self::source_filename(source)?;

        let (runtime, realms) = (&mut self.runtime, &mut self.realms);
        let state = realms.get_mut(&realm).ok_or_else(|| {
            ScriptError::new(ScriptErrorKind::InvalidRealm, "script realm is not live")
        })?;
        state.ensure_root_capacity()?;

        rooted!(&in(runtime.cx()) let mut result = UndefinedValue());
        let exception =
            evaluate_with_deadline(runtime, state.limits.max_evaluation_time(), |runtime| {
                let options = CompileOptionsWrapper::new(runtime.cx_no_gc(), filename, 1);
                match evaluate_script(
                    runtime.cx(),
                    state.global.handle(),
                    source.text(),
                    result.handle_mut(),
                    options,
                ) {
                    Ok(()) => Ok(None),
                    Err(()) if evaluation_expired() => Err(evaluation_timeout()),
                    Err(()) => {
                        let mut entered =
                            AutoRealm::new_from_handle(runtime.cx(), state.global.handle());
                        error_info_from_exception_stack_safe(&mut entered, result.handle_mut())
                            .map(Some)
                            .ok_or_else(|| {
                                ScriptError::new(
                                    ScriptErrorKind::Backend,
                                    "SpiderMonkey evaluation failed without a pending exception",
                                )
                            })
                    }
                }
            })?;
        let value = state.store_root(result.get())?;
        let completion = match exception {
            None => ScriptCompletion::Normal(value),
            Some(error) => ScriptCompletion::Throw(ScriptException {
                value,
                message: (!error.message.is_empty()).then_some(error.message),
                stack: None,
            }),
        };

        Ok(EvaluationOutcome {
            completion,
            diagnostics: Vec::new(),
        })
    }

    fn duplicate_root(&mut self, value: RootedValueId) -> Result<RootedValueId, ScriptError> {
        let state = self.state_mut(value.realm())?;
        let value = state.require_root(value)?;
        state.store_root(value)
    }

    fn release_root(&mut self, value: RootedValueId) -> Result<(), ScriptError> {
        let state = self.state_mut(value.realm())?;
        if state.roots.remove(&value).is_some() {
            Ok(())
        } else {
            Err(ScriptError::new(
                ScriptErrorKind::InvalidRoot,
                "script rooted value is not live",
            ))
        }
    }

    fn destroy_realm(&mut self, realm: RealmId) -> Result<(), ScriptError> {
        if self
            .document
            .is_some_and(|(binding, _)| binding.realm() == realm)
        {
            self.document = None;
        }
        if self.realms.remove(&realm).is_some() {
            Ok(())
        } else {
            Err(ScriptError::new(
                ScriptErrorKind::InvalidRealm,
                "script realm is not live",
            ))
        }
    }
}

impl Drop for SpiderMonkeyRuntime<'_> {
    fn drop(&mut self) {
        self.realms.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> ScriptRealmLimits {
        ScriptRealmLimits::try_new(1024, 8).unwrap()
    }

    #[test]
    fn real_spidermonkey_runtime_obeys_the_script_contract() {
        use rarog_script::DocumentScriptRuntime;
        let engine = SpiderMonkeyEngine::initialize().unwrap();
        let mut runtime = engine.create_runtime().unwrap();
        let realm = runtime.create_realm(limits()).unwrap();

        let normal = runtime
            .evaluate(realm.id(), ScriptSource::named("40 + 2", "normal.js"))
            .unwrap();
        let normal_value = match normal.completion {
            ScriptCompletion::Normal(value) => value,
            ScriptCompletion::Throw(_) => panic!("normal evaluation unexpectedly threw"),
        };

        let duplicate = runtime.duplicate_root(normal_value).unwrap();
        assert_ne!(normal_value, duplicate);
        runtime.release_root(normal_value).unwrap();
        assert_eq!(
            runtime.release_root(normal_value).unwrap_err().kind,
            ScriptErrorKind::InvalidRoot
        );
        runtime.release_root(duplicate).unwrap();

        let thrown = runtime
            .evaluate(
                realm.id(),
                ScriptSource::named("throw new Error('boom')", "throw.js"),
            )
            .unwrap();
        let exception = match thrown.completion {
            ScriptCompletion::Throw(exception) => exception,
            ScriptCompletion::Normal(_) => panic!("throwing evaluation unexpectedly completed"),
        };
        assert!(
            exception
                .message
                .as_deref()
                .is_some_and(|message| message.contains("boom"))
        );
        runtime.release_root(exception.value).unwrap();

        let oversized = "x".repeat(1025);
        assert_eq!(
            runtime
                .evaluate(realm.id(), ScriptSource::new(&oversized))
                .unwrap_err()
                .kind,
            ScriptErrorKind::ResourceLimit
        );

        let stale_realm = realm.id();
        runtime.destroy_realm(stale_realm).unwrap();
        assert_eq!(
            runtime
                .evaluate(stale_realm, ScriptSource::new("1"))
                .unwrap_err()
                .kind,
            ScriptErrorKind::InvalidRealm
        );

        let limited = runtime
            .create_realm(
                ScriptRealmLimits::try_new(1024, 1)
                    .unwrap()
                    .with_max_evaluation_time(Duration::from_secs(1))
                    .unwrap(),
            )
            .unwrap();
        for (source, stage) in [
            (
                "globalThis.stage = 1; try { while (true) {} } catch (_) { stage = 0 }",
                1,
            ),
            (
                "throw new Proxy({ toString() { stage = 2; while (true) {} } }, { has() { stage = 3; while (true) {} } })",
                3,
            ),
        ] {
            let error = runtime
                .evaluate(limited.id(), ScriptSource::new(source))
                .unwrap_err();
            assert_eq!(error, evaluation_timeout());

            let recovery = format!("if (stage !== {stage}) throw new Error('wrong stage'); 40 + 2");
            let recovered = runtime
                .evaluate(limited.id(), ScriptSource::new(&recovery))
                .unwrap();
            assert!(matches!(recovered.completion, ScriptCompletion::Normal(_)));
            runtime
                .release_root(recovered.completion.rooted_value())
                .unwrap();
        }
        runtime.destroy_realm(limited.id()).unwrap();

        let initial = "\"\\\n雪 🦅";
        let source = ScriptSource::new(
            "const root = document.documentElement; root.className += ' changed';",
        );
        assert_eq!(
            runtime
                .evaluate_document_script(source, Some(initial))
                .unwrap(),
            Some(format!("{initial} changed")),
        );
        let tokens = ScriptSource::new(
            r#"const root = document.documentElement;
            const list = root.classList;
            if (list.length !== 2 || list.item(1) !== 'Б' || list.item(2) !== null) throw Error();
            list.value = 'first old Б last';
            if (!list.replace('last', 'first') || String(list) !== 'first old Б') throw Error();
            if (!list.replace('first', 'Б') || list.value !== 'Б old') throw Error();
            if (list.replace('absent', 'bad')) throw Error();
            list.add('Б', 'ready', 'ready');
            list.remove('old', 'absent');
            if (!list.contains('ready') || list.toggle('ready')) throw Error();
            if (!list.toggle('active', true) || !list.toggle('active', true)) throw Error();
            if (list.toggle('missing', false) || root.className !== 'Б active') throw Error();
            root.className = 'x  x\ty';
            if (list.length !== 2 || !list.contains('y')) throw Error();
            for (const bad of ['', 'a b', 'a\fb']) {
                try { list.add('partial', bad); } catch { continue; }
                throw Error();
            }
            if (root.className !== 'x  x\ty') throw Error();
            try { list.add('z'.repeat(4096)); } catch {}
            list.add('__proto__', 'a\u00a0b');"#,
        );
        assert_eq!(
            runtime
                .evaluate_document_script(tokens, Some("old Б old"))
                .unwrap(),
            Some("x y __proto__ a\u{a0}b".into()),
        );
        for script in [
            "document.documentElement.classList.add('x'.repeat(4097))",
            "document.documentElement.classList.remove('ok', 'two words')",
            "document.documentElement.classList.toggle('ready'); throw Error()",
            "document.documentElement.classList.add.call({}, 'bad')",
        ] {
            assert!(
                runtime
                    .evaluate_document_script(ScriptSource::new(script), None)
                    .is_err()
            );
        }
        let title = "🦅".repeat(2048);
        let class = "'".repeat(4096);
        let updates = runtime
            .evaluate_document_updates(
                ScriptSource::new("document.title += ''; document.documentElement.className += ''"),
                Some(&class),
                &title,
            )
            .unwrap();
        assert_eq!(updates.title, Some(title));
        assert_eq!(updates.class_name, Some(class));
        for script in [
            "document.title = 'x'.repeat(4097)",
            r"document.title = '\ud800'",
        ] {
            assert!(
                runtime
                    .evaluate_document_updates(ScriptSource::new(script), None, "")
                    .is_err()
            );
            assert!(runtime.realms.is_empty());
        }
        let targets = [
            rarog_script::TextTarget {
                id: "__proto__",
                text: "Книга",
                kind: rarog_script::TargetKind::Text,
                class_name: Some("old old"),
            },
            rarog_script::TextTarget {
                id: "x",
                text: "",
                kind: rarog_script::TargetKind::Text,
                class_name: None,
            },
        ];
        let edits = runtime.evaluate_with_text_targets(ScriptSource::new(r#"
            const item = document.getElementById('__proto__');
            if (item.textContent !== 'Книга' || document.getElementById('constructor') !== null) throw 1;
            item.classList.replace("old", "новый");
            item.textContent = null;
            const x = document.getElementById('x');
            x.classList.remove('unknown');
            if (x.className || item.className !== 'новый' || document.documentElement.className) throw 3;
            x.textContent = '<b>literal</b>';
            if (x.textContent !== '<b>literal</b>' || item.textContent !== '') throw 2;
        "#), None, "", &targets).unwrap();
        assert_eq!(
            edits.elements,
            vec![
                rarog_script::ElementEdit {
                    index: 0,
                    text: Some(String::new()),
                    class_name: Some("новый".into())
                },
                rarog_script::ElementEdit {
                    index: 1,
                    text: Some("<b>literal</b>".into()),
                    class_name: None
                }
            ]
        );
        for source in [
            "document.getElementById('x').className = 'x'.repeat(4097)",
            "document.getElementById('x').textContent = 'x'.repeat(4097)",
            r"document.getElementById('x').textContent = '\ud800'",
        ] {
            assert!(
                runtime
                    .evaluate_with_text_targets(ScriptSource::new(source), None, "", &targets)
                    .is_err()
            );
            assert!(runtime.realms.is_empty());
        }

        let buttons = [rarog_script::TextTarget {
            id: "go",
            text: "Go",
            class_name: None,
            kind: rarog_script::TargetKind::Button,
        }];
        let register = ScriptSource::new(
            r#"
            const button = document.getElementById('go');
            button.addEventListener('click', () => { document.title = 'clicked' }, {once: true});
        "#,
        );
        runtime
            .evaluate_with_text_targets(register, None, "", &buttons)
            .unwrap();
        let stale = runtime.active_document().unwrap();
        runtime
            .evaluate_with_text_targets(register, None, "", &buttons)
            .unwrap();
        let current = runtime.active_document().unwrap();
        assert_ne!(stale, current);
        assert!(runtime.dispatch_click(stale, 0).is_err());
        assert!(runtime.dispatch_click(current, 1).is_err());
        assert_eq!(
            runtime
                .dispatch_click(current, 0)
                .unwrap()
                .document
                .title
                .as_deref(),
            Some("clicked")
        );
        assert!(runtime.realms.is_empty());
        assert!(runtime.dispatch_click(current, 0).is_err());

        let fields = [rarog_script::TextTarget {
            id: "q",
            text: "",
            class_name: None,
            kind: rarog_script::TargetKind::TextInput("A".into()),
        }];
        let on_input = ScriptSource::new(
            r#"
            const field = document.getElementById('q');
            const removed = () => { throw Error('removed') };
            field.addEventListener('input', removed);
            field.removeEventListener('input', removed);
            field.addEventListener('input', e => { document.title = e.target.value }, {once: true});
        "#,
        );
        runtime
            .evaluate_with_text_targets(on_input, None, "", &fields)
            .unwrap();
        let active = runtime.active_document().unwrap();
        assert!(runtime.dispatch_input(current, 0, "stale").is_err());
        assert!(
            runtime
                .dispatch_input(active, 0, &"x".repeat(1025))
                .is_err()
        );
        let literal = "Я😀'\\\0; throw Error()";
        assert_eq!(
            runtime
                .dispatch_input(active, 0, literal)
                .unwrap()
                .document
                .title
                .as_deref(),
            Some(literal)
        );
        assert!(runtime.realms.is_empty());

        let both = ScriptSource::new(
            r#"
            const field = document.getElementById("q");
            function report(e) { document.title = e.type + ":" + this.value; }
            field.addEventListener("input", report, {once: true});
            field.addEventListener("change", report, {once: true});
        "#,
        );
        runtime
            .evaluate_with_text_targets(both, None, "", &fields)
            .unwrap();
        let editing = runtime.active_document().unwrap();
        assert!(runtime.dispatch_change(active, 0, "stale").is_err());
        assert!(
            runtime
                .dispatch_change(editing, 0, &"x".repeat(1025))
                .is_err()
        );
        assert_eq!(
            runtime
                .dispatch_input(editing, 0, "Я")
                .unwrap()
                .document
                .title
                .as_deref(),
            Some("input:Я")
        );
        assert_eq!(
            runtime
                .dispatch_change(editing, 0, "Я")
                .unwrap()
                .document
                .title
                .as_deref(),
            Some("change:Я")
        );
        assert!(runtime.realms.is_empty());

        let block_once = ScriptSource::new(
            r#"
            const field = document.getElementById("q");
            field.addEventListener("beforeinput", e => {
                document.title = e.target.value + ":" + e.data;
                e.preventDefault();
            }, {once: true});
        "#,
        );
        runtime
            .evaluate_with_text_targets(block_once, None, "", &fields)
            .unwrap();
        let guard = runtime.active_document().unwrap();
        assert!(
            runtime
                .dispatch_before_input(editing, 0, rarog_script::TextEdit::DeleteForward)
                .is_err()
        );
        assert!(
            runtime
                .dispatch_before_input(guard, 0, rarog_script::TextEdit::Insert(&"Я".repeat(513)))
                .is_err()
        );
        let blocked = runtime
            .dispatch_before_input(guard, 0, rarog_script::TextEdit::Insert(literal))
            .unwrap();
        assert!(blocked.default_prevented);
        assert_eq!(blocked.edits.document.title, Some(format!("A:{literal}")));
        assert!(runtime.realms.is_empty());

        let form_targets = [
            rarog_script::TextTarget {
                id: "form",
                text: "",
                class_name: None,
                kind: rarog_script::TargetKind::Form,
            },
            rarog_script::TextTarget {
                id: "send",
                text: "",
                class_name: None,
                kind: rarog_script::TargetKind::Submitter,
            },
        ];
        let submit = ScriptSource::new(
            r#"
            const form = document.getElementById("form");
            const send = document.getElementById("send");
            form.addEventListener("submit", e => e.preventDefault(), { passive: true });
            form.addEventListener("submit", function(e) {
                if (e.target !== form || e.currentTarget !== this || this !== form ||
                    e.type !== "submit" || !e.cancelable || !e.bubbles || e.defaultPrevented ||
                    e.submitter !== send || e.submitter.id !== "send") throw Error("submit");
                e.preventDefault();
                if (e.defaultPrevented) document.title = "prevented";
            }, { once: true });
            form.addEventListener("submit", e => {
                if (!e.submitter) throw Error("failed dispatch");
            });
        "#,
        );
        runtime
            .evaluate_with_text_targets(submit, None, "", &form_targets)
            .unwrap();
        let bound = runtime.active_document().unwrap();
        assert!(runtime.dispatch_submit(guard, 0, Some(1)).is_err());
        assert!(runtime.dispatch_submit(bound, 0, Some(2)).is_err());
        let prevented = runtime.dispatch_submit(bound, 0, Some(1)).unwrap();
        assert!(prevented.default_prevented);
        assert_eq!(prevented.edits.document.title.as_deref(), Some("prevented"));
        assert!(
            !runtime
                .dispatch_submit(bound, 0, Some(1))
                .unwrap()
                .default_prevented
        );
        assert!(runtime.dispatch_submit(bound, 0, None).is_err());
        assert!(runtime.realms.is_empty());

        let spin_click = ScriptSource::new(
            "document.getElementById('go').addEventListener('click', () => { while(true) {} })",
        );
        runtime
            .evaluate_with_text_targets(spin_click, None, "", &buttons)
            .unwrap();
        let active = runtime.active_document().unwrap();
        assert_eq!(
            runtime.dispatch_click(active, 0).unwrap_err(),
            evaluation_timeout()
        );
        assert!(runtime.realms.is_empty());

        let lifecycle = ScriptSource::new(
            r#"const type = 'DOMContentLoaded', root = document.documentElement;
            const fail = () => { throw Error('unexpected dispatch') };
            const listener = { handleEvent(event) {
                if (this !== listener || event.type !== type || event.target !== document ||
                    event.currentTarget !== document || event.eventPhase !== 2 ||
                    !event.bubbles || event.cancelable) fail();
                root.className += ' объект';
                document.removeEventListener(type, fail);
                document.addEventListener(type, fail);
            }};
            document.addEventListener(type, listener, { once: true });
            document.addEventListener(type, listener);
            document.addEventListener(type, fail);
            document.addEventListener(type, function () {
                if (this !== document || document.readyState !== 'interactive') fail();
                root.className += ' capture';
            }, true);
            document.addEventListener('load', fail);
            Set.prototype.forEach = Reflect.apply = Object.freeze = fail;
            root.className = 'script';"#,
        );
        assert_eq!(
            runtime
                .evaluate_document_script(lifecycle, None)
                .unwrap()
                .as_deref(),
            Some("script capture объект")
        );
        for script in [
            "for (let i=0; i<129; i++) document.addEventListener('DOMContentLoaded', () => {})",
            "document.addEventListener('DOMContentLoaded', () => { document.documentElement.className = 'x'; throw 1 })",
        ] {
            assert!(
                runtime
                    .evaluate_document_script(ScriptSource::new(script), None)
                    .is_err()
            );
            assert!(runtime.realms.is_empty());
        }
        let stopped = ScriptSource::new(
            r#"const type = 'DOMContentLoaded';
            document.addEventListener(type, event => {
                document.documentElement.className = 'first';
                event.stopImmediatePropagation();
            });
            document.addEventListener(type, () => { throw Error('stopped') });"#,
        );
        assert_eq!(
            runtime
                .evaluate_document_script(stopped, None)
                .unwrap()
                .as_deref(),
            Some("first")
        );
        let spin = ScriptSource::new(
            "document.addEventListener('DOMContentLoaded', () => { while (true) {} })",
        );
        assert_eq!(
            runtime.evaluate_document_script(spin, None).unwrap_err(),
            evaluation_timeout()
        );
        assert!(runtime.realms.is_empty());

        let thrown = ScriptSource::new(
            "document.documentElement.className = 'discarded'; throw Error('abort');",
        );
        assert!(runtime.evaluate_document_script(thrown, None).is_err());
        let long = ScriptSource::new("document.documentElement.className = 'x'.repeat(4097);");
        assert!(runtime.evaluate_document_script(long, None).is_err());
        assert_eq!(
            runtime
                .evaluate_document_script(
                    ScriptSource::new("document.documentElement.className"),
                    None
                )
                .unwrap(),
            None,
        );
        assert!(runtime.realms.is_empty());
    }
}
