// Runs the calls of the sessions API that the test which framed this page asks for, and tells it of its events.
browser.sessions.onChanged.addListener(() => parent.postMessage({ changed: true }, "*"));
browser.tabs.onUpdated.addListener((tabId, change) => parent.postMessage({ tabId, icon: change.favIconUrl }, "*"), {
    properties: ["favIconUrl"],
});
addEventListener("message", async event => {
    const { id, name, args } = event.data;
    try {
        const method = name.startsWith("tabs.") ? browser.tabs[name.slice(5)] : browser.sessions[name];
        parent.postMessage({ id, result: await method(...args) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
