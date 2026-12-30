(() => {
    if (location.search !== "?" + new URL(browser.runtime.getURL("/")).host) return;
    const out = [];
    const say = (name, f) => {
        try {
            out.push(`${name}: ${f()}`);
        } catch (e) {
            out.push(`${name}: threw ${e && e.name}: ${e && e.message}`);
        }
    };
    const secret = { csSecret: "content-script value" };
    window.csGlobalSecret = "cs-global";
    say("typeof wrappedJSObject", () => typeof window.wrappedJSObject);
    say("same object each time", () => window.wrappedJSObject === window.wrappedJSObject);
    say("wrappedJSObject === window", () => window.wrappedJSObject === window);
    say("page global via wrapped", () => window.wrappedJSObject.pageValue);
    say("page global via plain window", () => String(window.pageValue));
    say("page function via wrapped", () => window.wrappedJSObject.pageFunction(2));
    say("self.wrappedJSObject === window.wrappedJSObject", () => self.wrappedJSObject === window.wrappedJSObject);
    say(
        "document.wrappedJSObject is page document",
        () => document.wrappedJSObject === window.wrappedJSObject.document
    );
    say("set raw object", () => {
        window.wrappedJSObject.rawObject = secret;
        return "ok";
    });
    const date = new Date(0),
        re = /ab+/gi,
        bytes = new Uint8Array([1, 2, 3]);
    const cyclic = { name: "cyclic" };
    cyclic.self = cyclic;
    say("clone plain", () => {
        window.wrappedJSObject.clonedPlain = cloneInto(
            { a: 1, nested: { b: [2, 3] }, d: date, r: re, t: bytes, m: new Map([[1, 2]]), s: new Set([1]) },
            window
        );
        return "ok";
    });
    say("clone cyclic", () => {
        window.wrappedJSObject.clonedCyclic = cloneInto(cyclic, window.wrappedJSObject);
        return "ok";
    });
    say("clone with getter", () => {
        let calls = 0;
        const o = {
            get g() {
                ++calls;
                return 42;
            },
            get nested() {
                return { value: 42 };
            },
        };
        window.wrappedJSObject.clonedGetter = cloneInto(o, window);
        return `getter calls ${calls}`;
    });
    say("clone function, default", () => {
        cloneInto(
            {
                f() {
                    return 1;
                },
            },
            window
        );
        return "ok";
    });
    say("clone function, cloneFunctions", () => {
        window.wrappedJSObject.clonedFunction = cloneInto(
            {
                f(x) {
                    return [typeof browser, typeof chrome, x * 10].join(",");
                },
            },
            window,
            { cloneFunctions: true }
        );
        return "ok";
    });
    say("clone DOM node, default", () => {
        cloneInto({ el: document.body }, window);
        return "ok";
    });
    say("clone DOM node, wrapReflectors", () => {
        window.wrappedJSObject.clonedNode = cloneInto({ el: document.body }, window, { wrapReflectors: true });
        return "ok";
    });
    say("clone Blob, default", () => {
        const c = cloneInto(new Blob(["xy"], { type: "text/plain" }), window);
        return `${c.size} ${c.type} ${Object.getPrototypeOf(c.wrappedJSObject || c) === window.wrappedJSObject.Blob.prototype}`;
    });
    say("clone Blob and File, wrapReflectors", () => {
        const blob = new Blob(["xy"]);
        const c = cloneInto({ blob, file: new File(["abc"], "a.txt") }, window, { wrapReflectors: true });
        return `${c.blob.size} ${c.blob === blob} ${c.file.name} ${c.file.size}`;
    });
    say("clone class instance", () => {
        class K {
            constructor() {
                this.v = 1;
            }
            m() {}
        }
        const c = cloneInto(new K(), window);
        return `${Object.keys(c)} ${typeof c.m}`;
    });
    say("clone error", () => {
        const c = cloneInto(new TypeError("bad"), window);
        return `${c.name} ${c.message}`;
    });
    say("clone into document", () => {
        const c = cloneInto({ a: 1 }, document);
        return typeof c;
    });
    say("clone result is page object", () => {
        const c = cloneInto({ a: 1 }, window);
        return Object.getPrototypeOf(c.wrappedJSObject || c) === window.wrappedJSObject.Object.prototype;
    });
    say("clone primitive", () => cloneInto(5, window));
    say("clone array", () => {
        const c = cloneInto([1, { x: 2 }], window);
        return Array.isArray(c) + " " + c.length;
    });
    say("typeof XPCNativeWrapper", () => typeof XPCNativeWrapper);
    say("XPCNativeWrapper(wrapped) === window", () => XPCNativeWrapper(window.wrappedJSObject) === window);
    say("XPCNativeWrapper(wrapped).pageValue", () => String(XPCNativeWrapper(window.wrappedJSObject).pageValue));
    say("XPCNativeWrapper(plain object)", () => {
        const o = { a: 1 };
        return XPCNativeWrapper(o) === o;
    });
    say("XPCNativeWrapper(page object)", () => {
        const p = window.wrappedJSObject.pageObject;
        const w = XPCNativeWrapper(p);
        return `${w === p} ${String(w.pageProp)}`;
    });
    say("XPCNativeWrapper.unwrap", () => typeof XPCNativeWrapper.unwrap);
    say(
        "XPCNativeWrapper(document.wrappedJSObject) === document",
        () => XPCNativeWrapper(document.wrappedJSObject) === document
    );
    say("typeof exportFunction", () => typeof exportFunction);
    const page = window.wrappedJSObject;
    say("same handle across scripts", () => window.__kept === page);
    say("assign through kept handle", () => {
        window.__kept.keptData = cloneInto({ n: 1 }, window);
        return "ok";
    });
    say("waived getter", () => page.data.g);
    say("getter runs after waived read", () => page.runs);
    const view = XPCNativeWrapper(page.data);
    say("data", () => view.d);
    say("getter", () => view.g);
    say("method", () => typeof view.f);
    say("keys", () => Object.keys(view).join(","));
    say("hidden getter descriptor", () => Object.getOwnPropertyDescriptor(view, "g"));
    say("hidden method membership", () => "f" in view);
    say("nested data", () => view.nested.v);
    say("nested getter", () => view.nested.g);
    say("nested view identity", () => view.nested === XPCNativeWrapper(page.data.nested));
    say("clone of a view", () => JSON.stringify(structuredClone(view)));
    say("clone of an array with a view", () => JSON.stringify(cloneInto([view, { view }], window)));
    const collections = XPCNativeWrapper(page.collections);
    say("clone of a view of a Map and a Set", () => {
        const { map, set } = structuredClone(collections);
        return JSON.stringify([...map, ...set]);
    });
    say("clone of a view of an error", () => {
        const { error, namedError } = structuredClone(XPCNativeWrapper(page.errors));
        return [error, namedError].join(",");
    });
    say("transfer of a view", () => {
        const buffer = XPCNativeWrapper(page.buffer);
        return [structuredClone(buffer, { transfer: [buffer] }).byteLength, page.buffer.byteLength].join(",");
    });
    say("live data", () => ++page.data.d === view.d);
    const writes = XPCNativeWrapper(page.writes);
    for (const key of ["data", "own", "inherited", "missing", "locked", "hidden"])
        say("write " + key, () => Reflect.set(writes, key, 42));
    say("write function", () => (writes.fn = () => 1));
    say("write page function", () => {
        writes.pageFn = page.pageFunction;
        return [typeof writes.pageFn, page.writes.pageFn(2)].join(",");
    });
    say("write inherited builtin", () => Reflect.set(writes, "toString", 1));
    say("write clone", () => {
        writes.copy = cloneInto({ x: 7 }, window);
        return writes.copy.x;
    });
    say("class method", () => typeof XPCNativeWrapper(page.instance).m);
    say("class data", () => XPCNativeWrapper(page.instance).own);
    say("array", () => {
        const a = XPCNativeWrapper(page.arr);
        return [Array.isArray(a), a.length, a[0], String(a[1])].join(",");
    });
    say("array length from page object", () => {
        try {
            XPCNativeWrapper(page.arr).length = page.lengthValue;
            return "set";
        } catch (e) {
            return [e === page.lengthError, Object.getPrototypeOf(e) === Object.prototype].join(",");
        }
    });
    say("getter runs after view reads", () => page.runs);
    say("wrapped function", () => XPCNativeWrapper(page.pageFunction)(2));
    say("element expando", () => XPCNativeWrapper(document.body.wrappedJSObject).expando);
    say("waived expando", () => document.body.wrappedJSObject.expando);
    say("plain expando", () => document.body.expando);
    say(
        "native method",
        () => XPCNativeWrapper(document.body.wrappedJSObject).appendChild === Node.prototype.appendChild
    );
    say("unwrap page object", () => XPCNativeWrapper.unwrap(XPCNativeWrapper(page.pageObject)) === page.pageObject);
    say("unwrap window", () => XPCNativeWrapper.unwrap(window) === page);
    say(
        "clone into document prototype",
        () => Object.getPrototypeOf(cloneInto({}, document)) === page.Object.prototype
    );
    say("clone into child window", () => {
        const frame = document.createElement("iframe");
        document.body.append(frame);
        const child = frame.contentWindow;
        const clone = cloneInto({ f() {} }, child, { cloneFunctions: true });
        const wrapped = XPCNativeWrapper.unwrap(child);
        const data = Object.getPrototypeOf(clone) === wrapped.Object.prototype;
        const callback = Object.getPrototypeOf(clone.f) === wrapped.Function.prototype;
        frame.remove();
        return [data, callback].join(",");
    });
    say("raw function", () => {
        page.rawFunction = () => csGlobalSecret;
        return "ok";
    });
    say("nested assignment", () => {
        page.pageObject.raw = secret;
        return "ok";
    });
    say("function argument", () => {
        page.accept(secret);
        return "ok";
    });
    say("clone callbacks", () => {
        page.callbacks = cloneInto(
            {
                check(x, y) {
                    x.n++;
                    return [x === y, Object.getPrototypeOf(x) === Object.prototype, x.n].join(",");
                },
                result() {
                    return { n: 1 };
                },
                fail() {
                    throw secret;
                },
            },
            window,
            { cloneFunctions: true }
        );
        return "ok";
    });
    const publish = (defineAs, f) => exportFunction(f, window, { defineAs });
    say("named export", () => {
        const seen = [];
        publish("argTypes", () => seen.join(","));
        const f = publish("e1", function (x) {
            seen.push(typeof x);
            return x * 2;
        });
        return [typeof f, f === page.e1].join(",");
    });
    say("unnamed export", () => {
        const f = exportFunction(function () {
            return 7;
        }, window);
        page.e2 = f;
        return typeof f;
    });
    say("bound export", () => {
        function add(x, y, z) {
            return x + y + z;
        }
        const bound = add.bind(null, 1);
        publish("boundSum", bound);
        page.clonedSum = cloneInto(bound, window, { cloneFunctions: true });
        return "ok";
    });
    say("export length getter", () => {
        const f = () => {};
        let reads = 0;
        Object.defineProperty(f, "length", {
            configurable: true,
            get() {
                ++reads;
                return 4.5;
            },
        });
        publish("customLength", f);
        delete f.length;
        Object.setPrototypeOf(f, { length: 5 });
        publish("inheritedLength", f);
        return reads;
    });
    say("page object export", () => typeof exportFunction(() => 8, page.pageObject, { defineAs: "m" }));
    say("document export", () => typeof exportFunction(() => 9, document, { defineAs: "docFn" }));
    say("export non-function", () => exportFunction({}, window));
    say("local export", () => {
        const local = {};
        const f = exportFunction(() => 10, local, { defineAs: "localOnly" });
        return [typeof f, local.localOnly()].join(",");
    });
    say("export callbacks", () => {
        publish("readArg", o => o.a + 1);
        publish("callsBack", cb => cb(5));
        publish("readCallbackResult", cb => cb().g);
        publish("readConstructedResult", C => new C().g);
        publish("mutateArg", o => {
            o.injected = "from cs";
            o.raw = secret;
        });
        publish("passRaw", cb => cb(secret));
        publish("retRaw", () => ({ b: 2 }));
        publish("retClone", () => cloneInto({ b: 2 }, window));
        publish("thrower", () => {
            throw new Error("cs secret error");
        });
        publish("thisCheck", function () {
            return [this === window, this === page].join("/");
        });
        publish("giveThis", function () {
            return this;
        });
        publish("arrow", x => x + 100);
        const inspect = w => {
            try {
                return [typeof w, typeof w.document].join("/");
            } catch (e) {
                return e.name;
            }
        };
        publish("strict", inspect);
        exportFunction(inspect, window, { defineAs: "lenient", allowCrossOriginArguments: true });
        return "ok";
    });
    document.getElementById("cs").textContent = out.join("\n");
})();
