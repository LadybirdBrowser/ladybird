(async () => {
    if (location.search !== "?" + new URL(browser.runtime.getURL("/")).host) return;
    const page = window.wrappedJSObject;
    const lines = [];
    const ask = type => document.dispatchEvent(new Event(type));
    const say = async (name, f) => {
        try {
            lines.push(`${name}: ${JSON.stringify(await f())}`);
        } catch (e) {
            lines.push(`${name}: threw ${e.name}: ${e.message}`);
        }
    };
    const dispatch = (name, makeEvent) => {
        document.documentElement.dataset.case = name;
        window.dispatchEvent(makeEvent());
    };
    const detail = (name, value) => dispatch(name, () => new CustomEvent("probe", { detail: value }));
    const times10 = x => (typeof x === "object" ? x.n : x) * 10;
    const cloned = value => cloneInto(value, document, { cloneFunctions: true, wrapReflectors: true });

    detail("array", cloned(["a", "b"]));
    detail("array, cloned into the window", cloneInto(["a", "b"], window));
    detail("nested", cloned({ a: 1, b: { c: [1, { d: 2 }] } }));
    detail("bytes", cloned(new Uint8Array([1, 2])));
    detail("map", cloned(new Map([[1, 2]])));
    detail("string", cloned("text"));
    detail("node in an object", cloned({ node: document.body }));
    detail("function", cloned(times10));
    detail("function in an object", cloned({ f: times10 }));
    detail("exported function", exportFunction(times10, window));
    detail("page object", page.pageObject);
    detail("page function", page.pageFunction);
    detail("page function in a clone", cloned({ f: page.pageFunction }));
    detail("page function in a clone of a page object", cloned(page.pageObjectWithFunction));
    detail("uncloned object", { a: 1 });
    detail("clone in an uncloned object", { a: cloned([1]) });
    detail("node", document.body);
    dispatch("initCustomEvent()", () => {
        const event = document.createEvent("CustomEvent");
        event.initCustomEvent("probe", false, false, cloned([1]));
        return event;
    });
    dispatch("MessageEvent", () => new MessageEvent("probe", { data: cloned([1]) }));
    dispatch("ErrorEvent", () => new ErrorEvent("probe", { error: cloned([1]) }));

    const kept = cloned({ n: 1 });
    detail("object that the page changes", kept);
    detail("the same object again", kept);
    await say("the page's change", () => kept.changed);
    await say("own detail", () => new CustomEvent("own", { detail: kept }).detail === kept);
    window.addEventListener("from-page", event => {
        say("detail of the page", () => event.detail);
        say("detail of the page, twice", () => event.detail === event.detail);
    });
    ask("send-event");

    await say("structuredClone() of a clone", () => structuredClone(cloned({ a: [1] })));
    await say("structuredClone() of an object with a clone", () => structuredClone({ x: cloned({ a: [1] }) }));
    await say("structuredClone() of a page object", () => structuredClone(page.pageObject));
    await say("structuredClone() of a page object with a function", () => structuredClone(page.pageObjectWithFunction));
    await say("structuredClone() of an object that has a page object twice", () => {
        const clone = structuredClone([page.pageObject, page.pageObject]);
        return clone[0] === clone[1];
    });
    await say("pushState()", () => {
        history.pushState(cloned({ s: [1] }), "");
        return history.state;
    });
    ask("read-history");

    const post = (value, transfer = []) =>
        new Promise((resolve, reject) => {
            window.addEventListener("message", event => resolve(event.data), { once: true });
            try {
                window.postMessage(value, "*", transfer);
            } catch (e) {
                reject(e);
            }
        });
    await say("postMessage()", () => post(cloned({ p: [1] })));
    await say("postMessage() of a page object", () => post(page.pageObject));
    await say("postMessage() of an object with a clone", () => post({ r: cloned([1]) }));
    await say("postMessage() that transfers a buffer", async () => {
        const bytes = cloned(new Uint8Array([1, 2]));
        return [Array.from(await post(bytes, [bytes.buffer])), bytes.byteLength];
    });
    await say("MessagePort", () => {
        const { port1, port2 } = new MessageChannel();
        return new Promise(resolve => {
            port1.onmessage = event => resolve(event.data);
            port2.postMessage(cloned({ p: [1] }));
        });
    });
    await say("postMessage() with the sending port's handle", () => {
        const { port1 } = new MessageChannel();
        port1.postMessage(null, [cloned(port1)]);
    });
    await say("postMessage() with a port and its handle", () => {
        const { port1, port2 } = new MessageChannel();
        const handle = cloned(port2);
        try {
            port1.postMessage(null, { transfer: [handle, port2] });
        } catch (error) {
            const copy = structuredClone(port2, { transfer: [port2] });
            return [error.name, copy instanceof MessagePort];
        }
    });
    await say("structuredClone() with a port and its handle", () => {
        const { port1 } = new MessageChannel();
        const handle = cloned(port1);
        const value = {
            get property() {
                throw new Error("read before checking for duplicates");
            },
        };
        return structuredClone(value, { transfer: [port1, handle] });
    });
    await say("one port through both wrappers", () => {
        const { port1 } = new MessageChannel();
        const object = cloned({ port: port1 });
        const copy = structuredClone([port1, object], { transfer: [object.port] });
        return copy[0] instanceof MessagePort && copy[0] === copy[1].port;
    });
    await say("runtime.sendMessage()", () => browser.runtime.sendMessage(cloned({ p: [1] })));
    browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
        if (message === "reply") sendResponse({ data: cloneInto({ n: 1 }, window) });
        if (message === "promise") return Promise.resolve({ nested: [cloned({ n: 2 }), page.pageObject] });
        if (message === "filtered")
            sendResponse({ proxy: new Proxy(cloned({}), {}), fn: page.pageFunction, pageProxy: page.pageProxy });
    });
    await say("sendResponse()", () => browser.runtime.sendMessage("reply"));
    await say("promise reply", () => browser.runtime.sendMessage("promise"));
    await say("scripting.executeScript()", () => browser.runtime.sendMessage("inject"));
    await say("tabs.executeScript()", () => browser.runtime.sendMessage("legacy"));
    await say("proxies and functions in a reply", () => browser.runtime.sendMessage("filtered"));
    await say("storage", async () => {
        await browser.storage.local.set({ key: cloned({ p: [1] }) });
        return browser.storage.local.get("key");
    });
    exportFunction(name => ({ clone: cloned([1]), node: document.body, page: page.pageObject })[name], window, {
        defineAs: "exported",
    });
    ask("call-exported");
    document.documentElement.dataset.lines = lines.join("\n");
    ask("finish");
})();
