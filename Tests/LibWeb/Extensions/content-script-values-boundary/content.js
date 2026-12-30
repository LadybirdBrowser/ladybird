(async () => {
    if (!location.search.includes(new URL(browser.runtime.getURL("/")).host)) return;
    const page = window.wrappedJSObject;
    const root = document.documentElement;
    const lines = [];
    const say = async (name, f) => {
        try {
            lines.push(`${name}: ${JSON.stringify(await f())}`);
        } catch (e) {
            lines.push(`${name}: threw ${e.name}: ${e.message}, of this realm: ${e instanceof Error}`);
        }
    };
    const detail = (name, value) => {
        root.dataset.case = name;
        delete root.dataset.other;
        window.dispatchEvent(new CustomEvent("probe", { detail: value }));
        lines.push(`${name}, other extension: ${root.dataset.other}`);
    };
    const cloned = value => cloneInto(value, document);
    const addFrame = async src => {
        const frame = document.createElement("iframe");
        frame.src = src;
        const loaded = new Promise(resolve => (frame.onload = resolve));
        document.body.append(frame);
        await loaded;
        return frame;
    };
    const post = (frame, value) =>
        new Promise(resolve => {
            window.addEventListener("message", function receive(event) {
                if (event.data?.answer === undefined) return;
                window.removeEventListener("message", receive);
                resolve(event.data.answer);
            });
            frame.contentWindow.postMessage(value, "*");
        });

    const { otherOrigin, sameOrigin } = root.dataset;
    for (const [name, src] of [
        ["frame of another origin", otherOrigin],
        ["extension page", browser.runtime.getURL("panel.html")],
    ]) {
        const frame = await addFrame(src);
        await say(`${name}, clone`, () => post(frame, cloned({ p: [1] })));
        await say(`${name}, page object`, () => post(frame, page.pageObject));
        await say(`${name}, object with a clone`, () => post(frame, { r: cloned([1]) }));
    }
    await say("background page, clone", () => browser.runtime.sendMessage(cloned({ p: [1] })));
    detail("clone", cloned({ p: [1] }));
    detail("page object", page.pageObject);
    detail("page function", page.pageFunction);

    await say("own Proxy, postMessage()", () => window.postMessage(new Proxy({}, {}), "*"));
    await say("own Proxy around a clone", () => structuredClone(new Proxy(cloned({}), {})));
    await say("object with an own Proxy", () => structuredClone({ x: new Proxy({}, {}) }));
    await say("page Proxy", () => structuredClone(page.pageProxy));
    await say("page object with a page Proxy", () => structuredClone(page.objectWithProxy));
    detail("own Proxy", new Proxy({ a: 1 }, {}));

    await say("getter", () => structuredClone(page.getterObject));
    await say("getter in an own object", () => structuredClone({ x: page.getterObject }));
    await say("getter, runtime.sendMessage()", () => browser.runtime.sendMessage(page.getterObject));
    await say("getter that throws", () => structuredClone(page.throwingObject));
    const kept = cloned({ n: 1 });
    page.addGetter(kept);
    await say("getter that the page added to a clone", () => structuredClone(kept));

    const child = await addFrame(sameOrigin);
    const childWindow = page.document.querySelector("iframe:last-of-type").contentWindow;
    const childObject = childWindow.childObject;
    const ownPageOfChild = child.contentWindow.wrappedJSObject;
    await say("clone, in a frame's own page", () => ownPageOfChild.describe(cloneInto(["a"], child.contentWindow)));
    await say("page object, in a frame's own page", () => ownPageOfChild.describe(page.pageObject));
    await say("frame's object through both frames", () => ownPageOfChild.isChildObject(childObject));
    await say("clone into a frame's own page", () => ownPageOfChild.describe(cloneInto(["b"], ownPageOfChild)));
    await say("clone in a view of a frame's object", () => {
        const view = XPCNativeWrapper(childObject);
        view.added = cloneInto(["c"], child.contentWindow);
        const { added } = childObject;
        delete childObject.added;
        return added;
    });
    const childClone = cloneInto({ made: [1] }, childWindow);
    detail("clone for a frame of the same origin", childClone);
    await new Promise(resolve => {
        child.onload = resolve;
        child.contentWindow.location.reload();
    });
    await say("page object after a navigation", () => structuredClone(childObject));
    await say("clone after a navigation", () => structuredClone(childClone));
    detail("page object after a navigation", childObject);
    child.remove();
    await say("page object of a removed frame", () => structuredClone(childObject));

    root.dataset.lines = lines.join("\n");
    document.dispatchEvent(new Event("finish"));
})();
