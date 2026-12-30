// Runs the calls of the sessions API that the test which framed this page asks for, and tells it of its events.
browser.sessions.onChanged.addListener(() => parent.postMessage({ changed: true }, "*"));
browser.tabs.onUpdated.addListener(
    (tabId, change, tab) => {
        if (tab.title === "Website" && tab.favIconUrl) parent.postMessage({ tabId, icon: tab.favIconUrl }, "*");
    },
    { properties: ["favIconUrl", "title"] }
);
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
async function optionalValueCallsWithoutSlice(tabId) {
    const slice = Array.prototype.slice;
    Array.prototype.slice = () => {
        throw new Error("slice called");
    };
    let get;
    let remove;
    try {
        get = browser.sessions.getTabValue(tabId, "key", null);
        remove = browser.sessions.removeTabValue(tabId, "unused", undefined);
    } finally {
        Array.prototype.slice = slice;
    }
    return [await get, await remove];
}
addEventListener("message", async event => {
    const { id, name, args } = event.data;
    try {
        if (name === "duplicateAndEdit") {
            parent.postMessage({ id, result: await duplicateAndEdit(...args) }, "*");
            return;
        }
        if (name === "optionalValueCallsWithoutSlice") {
            parent.postMessage({ id, result: await optionalValueCallsWithoutSlice(...args) }, "*");
            return;
        }
        if (name === "withCallback") {
            const [method, ...parameters] = args;
            browser.sessions[method](...parameters, result => {
                parent.postMessage({ id, result, error: browser.runtime.lastError?.message }, "*");
            });
            return;
        }
        if (name === "filterWithToJSON") {
            const filter = Object.defineProperty({ maxResults: 0 }, "toJSON", { value: () => ({ maxResults: 25 }) });
            const result = await browser.sessions.getRecentlyClosed(filter);
            parent.postMessage({ id, result: result.length }, "*");
            return;
        }
        if (name === "restoreWithToJSON") {
            await browser.sessions.restore({ toJSON: () => null });
            parent.postMessage({ id, result: "restored" }, "*");
            return;
        }
        if (name === "forgetWithToJSON") {
            await browser.sessions.forgetClosedTab(args[0], { toJSON: () => args[1] });
            parent.postMessage({ id, result: "forgotten" }, "*");
            return;
        }
        if (name === "forgetWindowWithToJSON") {
            await browser.sessions.forgetClosedWindow({ toJSON: () => args[0] });
            parent.postMessage({ id, result: "forgotten" }, "*");
            return;
        }
        const method = name.startsWith("tabs.") ? browser.tabs[name.slice(5)] : browser.sessions[name];
        parent.postMessage({ id, result: await method(...args) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
