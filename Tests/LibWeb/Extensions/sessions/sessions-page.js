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
addEventListener("message", async event => {
    const { id, name, args } = event.data;
    try {
        if (name === "duplicateAndEdit") {
            parent.postMessage({ id, result: await duplicateAndEdit(...args) }, "*");
            return;
        }
        const method = name.startsWith("tabs.") ? browser.tabs[name.slice(5)] : browser.sessions[name];
        parent.postMessage({ id, result: await method(...args) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
