((initial, limit, hadAttribute, initialTitle, titleLimit, targets, textLimit) => {
    "use strict";
    const state = Object.create(null);
    state.title = null;
    const element = Object.create(null);
    // Capture intrinsics before the guest can modify their prototypes.
    const NativeSet = Set;
    const bind = method => Function.call.bind(method);
    const add = bind(Set.prototype.add);
    const remove = bind(Set.prototype.delete);
    const has = bind(Set.prototype.has);
    const visit = bind(Set.prototype.forEach);
    const count = bind(Object.getOwnPropertyDescriptor(Set.prototype, "size").get);
    const exec = bind(RegExp.prototype.exec);
    const words = /[^\t\n\f\r ]+/g;
    const whitespace = /[\t\n\f\r ]/;
    function bindClasses(element, classKey, initialClass) {
        state[classKey] = null;
        const current = () => state[classKey] ?? initialClass ?? "";
        function assign(text) {
            if (text.length > limit) throw new RangeError("document class limit");
            state[classKey] = text;
        }

        function tokens() {
            const result = new NativeSet();
            const text = current();
            words.lastIndex = 0;
            let match;
            while ((match = exec(words, text)) !== null) add(result, match[0]);
            return result;
        }
        function commit(set) {
            let text = "";
            visit(set, token => {
                if (text) text += " ";
                if (text.length + token.length > limit) throw new RangeError("document class limit");
                text += token;
            });
            if (text || state[classKey] !== null || initialClass != null) assign(text);
        }
        function validate(token) {
            if (!token.length) throw new SyntaxError("empty class token");
            if (exec(whitespace, token)) {
                const error = new Error("class token contains ASCII whitespace");
                error.name = "InvalidCharacterError";
                throw error;
            }
        }
        function check(receiver, args, required) {
            if (receiver !== list || args.length < required) throw new TypeError("classList invocation");
        }
        function update(args, operation) {
            for (let i = 0; i < args.length; i++) args[i] = `${args[i]}`;
            for (let i = 0; i < args.length; i++) validate(args[i]);
            const set = tokens();
            let added = 0;
            for (let i = 0; i < args.length; i++) {
                const token = args[i];
                if (operation === add && !has(set, token)) {
                    added += token.length;
                    if (added > limit) throw new RangeError("document class limit");
                }
                operation(set, token);
            }
            commit(set);
        }

        const list = {
            get value() {
                check(this, arguments, 0);
                return current();
            },
            set value(value) {
                check(this, arguments, 1);
                assign(`${value}`);
            },
            toString() {
                check(this, arguments, 0);
                return current();
            },
            get length() {
                check(this, arguments, 0);
                return count(tokens());
            },
            item(index) {
                check(this, arguments, 1);
                let remaining = index >>> 0;
                let result = null;
                visit(tokens(), token => { if (remaining-- === 0) result = token; });
                return result;
            },
            contains(value) {
                check(this, arguments, 1);
                const token = `${value}`;
                return has(tokens(), token);
            },
            add(...values) {
                check(this, arguments, 0);
                update(values, add);
            },
            remove(...values) {
                check(this, arguments, 0);
                update(values, remove);
            },
            replace(oldValue, newValue) {
                check(this, arguments, 2);
                const oldToken = `${oldValue}`;
                const newToken = `${newValue}`;
                validate(oldToken);
                validate(newToken);
                const set = tokens();
                if (!has(set, oldToken)) return false;
                const result = new NativeSet();
                visit(set, token => add(result, token === oldToken ? newToken : token));
                commit(result);
                return true;
            },
            toggle(value, force) {
                check(this, arguments, 1);
                const token = `${value}`;
                validate(token);
                const set = tokens();
                const present = has(set, token);
                const wanted = force === undefined ? !present : !!force;
                if (wanted !== present) {
                    if (wanted) add(set, token);
                    else remove(set, token);
                    commit(set);
                }
                return wanted;
            }
        };
        function setClass(value) {
            if (this !== element) throw new TypeError("document element receiver");
            assign(`${value}`);
        }
        Object.defineProperties(element, {
            className: {
                get() {
                    if (this !== element) throw new TypeError("document element receiver");
                    return current();
                },
                set: setClass
            },
            classList: {
                get() {
                    if (this !== element) throw new TypeError("document element receiver");
                    return list;
                },
                set: setClass
            }
        });
    }
    bindClasses(element, "assigned", hadAttribute ? initial : null);
    const freeze = Object.freeze;
    const call = Reflect.apply;
    const listeners = new NativeSet();
    const loaded = "DOMContentLoaded";
    function changeListener(target, receiver, args, register, supported = loaded) {
        if (receiver !== target || args.length < 2) throw new TypeError("document listener invocation");
        const type = `${args[0]}`;
        const callback = args[1];
        if (callback == null) return;
        if (typeof callback !== "function" && typeof callback !== "object") {
            throw new TypeError("invalid listener");
        }
        const options = args.length > 2 ? args[2] : undefined;
        const dictionary = options != null && (typeof options === "object" || typeof options === "function");
        const capture = dictionary ? !!options.capture : !!options;
        const once = register && dictionary && !!options.once;
        const passive = register && dictionary && !!options.passive;
        if (register && dictionary && options.signal != null) throw new TypeError("unsupported signal");
        if (type !== supported && !(supported === "input" && (type === "change" || type === "beforeinput"))) return;
        let existing;
        visit(listeners, entry => {
            if (entry.target === target && entry.type === type && entry.callback === callback && entry.capture === capture) existing = entry;
        });
        if (!register) {
            remove(listeners, existing);
        } else if (!existing) {
            if (count(listeners) >= 128) throw new RangeError("document listener limit");
            add(listeners, { target, type, callback, capture, once, passive });
        }
    }
    const byId = Object.create(null);
    const submitters = Object.create(null);
    for (let i = 0; i < targets.length; i++) {
        const [id, initialText, initialClass, eventType, initialValue] = targets[i];
        const key = "text" + i;
        state[key] = null;
        if (eventType === "submit" || eventType === "submitter") {
            state["class" + i] = null;
            const control = { id };
            if (eventType === "submit") {
                control.addEventListener = function(type, callback) { changeListener(control, this, arguments, true, "submit"); };
                control.removeEventListener = function(type, callback) { changeListener(control, this, arguments, false, "submit"); };
                state["submit" + i] = slot => dispatchAt(control, "submit", {
                    submitter: submitters[slot] ?? null
                });
            } else {
                submitters[i] = control;
            }
            if (id && !byId[id]) byId[id] = freeze(control);
            continue;
        }
        const target = {
            get textContent() {
                if (this !== target) throw new TypeError("text receiver");
                return state[key] ?? initialText;
            },
            set textContent(value) {
                if (this !== target) throw new TypeError("text receiver");
                if (eventType === "input") throw new TypeError("unsupported input text");
                const text = value == null ? "" : `${value}`;
                if (text.length > textLimit) throw new RangeError("element text limit");
                state[key] = text;
            }
        };
        if (eventType) {
            target.addEventListener = function(type, callback) { changeListener(target, this, arguments, true, eventType); };
            target.removeEventListener = function(type, callback) { changeListener(target, this, arguments, false, eventType); };
            if (eventType === "input") {
                let value = initialValue;
                Object.defineProperty(target, "value", { get() {
                    if (this !== target) throw new TypeError("input receiver");
                    return value;
                } });
                let pending;
                for (const inputType of ["insertText", "deleteContentBackward", "deleteContentForward"]) {
                    state[inputType + i] = data => {
                        const edit = { inputType, data: data ?? null, isComposing: false };
                        const status = dispatchAt(target, "beforeinput", edit);
                        pending = status & 2 ? undefined : edit;
                        return status;
                    };
                }
                state["input" + i] = next => {
                    value = next;
                    const edit = pending;
                    pending = undefined;
                    return dispatchAt(target, "input", edit);
                };
                state["change" + i] = next => {
                    value = next;
                    return dispatchAt(target, "change");
                };
            } else {
                state["click" + i] = () => dispatchAt(target, "click");
            }
        }
        bindClasses(target, "class" + i, initialClass);
        if (id && !byId[id]) byId[id] = freeze(target);
    }
    const doc = freeze({
        getElementById(id) {
            if (this !== doc || !arguments.length) throw new TypeError("document lookup");
            return byId[`${id}`] ?? null;
        },
        documentElement: element,
        readyState: "interactive",
        get title() {
            if (this !== doc) throw new TypeError("document title receiver");
            if (state.title === null) return initialTitle;
            let result = "";
            words.lastIndex = 0;
            let match;
            while ((match = exec(words, state.title)) !== null) {
                if (result) result += " ";
                result += match[0];
            }
            return result;
        },
        set title(value) {
            if (this !== doc) throw new TypeError("document title receiver");
            const text = `${value}`;
            if (text.length > titleLimit) throw new RangeError("document title limit");
            state.title = text;
        },
        addEventListener(type, callback) { changeListener(doc, this, arguments, true); },
        removeEventListener(type, callback) { changeListener(doc, this, arguments, false); }
    });
    Object.defineProperty(globalThis, "document", { value: doc });

    state.finish = () => dispatchAt(doc, loaded);
    function dispatchAt(target, type, details) {
        const cancelable = type === "click" || type === "beforeinput" || type === "submit";
        let invoked = false;
        let passive = false;
        let stopped = false;
        let immediate = false;
        let prevented = false;
        const event = freeze({
            type, target, currentTarget: target, eventPhase: 2,
            bubbles: true, cancelable,
            ...details,
            get defaultPrevented() { return prevented; },
            preventDefault() { if (cancelable && !passive) prevented = true; },
            stopPropagation() { stopped = true; },
            stopImmediatePropagation() { stopped = immediate = true; }
        });
        function dispatch(capture) {
            // Snapshot each phase, but honor removals before a listener's turn.
            const snapshot = new NativeSet();
            visit(listeners, entry => {
                if (entry.target === target && entry.type === type && entry.capture === capture) add(snapshot, entry);
            });
            visit(snapshot, entry => {
                if (immediate || !has(listeners, entry)) return;
                invoked = true;
                if (entry.once) remove(listeners, entry);
                passive = entry.passive;
                const callback = entry.callback;
                if (typeof callback === "function") call(callback, target, [event]);
                else call(callback.handleEvent, callback, [event]);
                passive = false;
            });
        }
        dispatch(true);
        if (!stopped) dispatch(false);
        let interactive = false;
        visit(listeners, entry => {
            if (entry.target !== doc) interactive = true;
        });
        return (interactive ? 1 : 0) | (prevented ? 2 : 0) | (invoked ? 4 : 0);
    }
    return state;
})
