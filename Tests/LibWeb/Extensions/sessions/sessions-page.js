// Runs the calls of the sessions API that the test which framed this page asks for, and tells it of its events.
browser.sessions.onChanged.addListener(() => parent.postMessage({ changed: true }, "*"));
browser.tabs.onUpdated.addListener((tabId, change) => parent.postMessage({ tabId, icon: change.favIconUrl }, "*"), {
    properties: ["favIconUrl"],
});
async function duplicateAndEdit(tabId, key, value) {
    // The creation event can arrive before the reply, alongside events from other tests.
    const values = new Map();
    function atCreation(id) {
        if (!values.has(id)) values.set(id, Promise.withResolvers());
        return values.get(id);
    }
    function created(tab) {
        // An unrelated tab may already have closed.
        atCreation(tab.id).resolve(browser.sessions.getTabValue(tab.id, key).catch(() => undefined));
    }
    browser.tabs.onCreated.addListener(created);
    try {
        const { id } = await browser.tabs.duplicate(tabId, { active: false });
        const previous = await atCreation(id).promise;
        await browser.sessions.setTabValue(id, key, value);
        return { id, previous };
    } finally {
        browser.tabs.onCreated.removeListener(created);
    }
}
function setWithCustomIterator(method, target) {
    const iterator = Array.prototype[Symbol.iterator];
    Array.prototype[Symbol.iterator] = () => [target, "iterator", "substituted"].values();
    try {
        return browser.sessions[method](target, "iterator", "requested");
    } finally {
        Array.prototype[Symbol.iterator] = iterator;
    }
}
addEventListener("message", async event => {
    const { id, name, args } = event.data;
    try {
        if (name === "setWithCustomIterator") {
            parent.postMessage({ id, result: await setWithCustomIterator(...args) }, "*");
            return;
        }
        if (name === "duplicateAndEdit") {
            parent.postMessage({ id, result: await duplicateAndEdit(...args) }, "*");
            return;
        }
        // postMessage cannot carry a function. Install toJSON() in the caller's realm.
        for (const arg of args) {
            if (arg == null || !Object.hasOwn(arg, "serializeAs")) continue;
            let called = false;
            arg.toJSON = () => {
                if (called) throw new Error("Serialized twice");
                called = true;
                return arg.serializeAs;
            };
        }
        const method = name.startsWith("tabs.") ? browser.tabs[name.slice(5)] : browser.sessions[name];
        parent.postMessage({ id, result: await method(...args) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
