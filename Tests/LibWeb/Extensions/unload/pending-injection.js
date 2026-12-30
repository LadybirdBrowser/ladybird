// Run in the document that owns the deferred script. Its request can start before the tab has committed
// the navigation, when the extension cannot yet inject into the tab.
(() => {
    const id = browser.runtime.id;
    const report = (step, value) => opener?.postMessage({ id, step, value }, "*");
    if (!location.pathname.endsWith(`/reload-pending-injection-page-${id}`)) return;

    browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
        if (message === "who") sendResponse("the load before");
    });
    addEventListener("message", event => {
        if (event.data?.reloadAndAsk === id) browser.runtime.sendMessage({ reloadAndAsk: event.data.report });
    });
    browser.runtime.sendMessage("ask").then(
        answer => report("listening", answer),
        error => report("listening", `rejected: ${error.message}`)
    );
})();
