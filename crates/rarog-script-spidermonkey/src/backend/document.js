((initial, limit, hadAttribute) => {
    "use strict";
    const state = { assigned: null };
    const element = Object.create(null);
    const current = () => state.assigned ?? initial;
    function assign(text) {
        if (text.length > limit) throw new RangeError("document class limit");
        state.assigned = text;
    }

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
        if (text || state.assigned !== null || hadAttribute) assign(text);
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
    Object.defineProperty(globalThis, "document", { value: Object.freeze({ documentElement: element }) });
    return state;
})
