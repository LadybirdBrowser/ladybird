// Run in the document that owns the deferred script. Its request can start before the tab has committed
// the navigation, when the extension cannot yet inject into the tab.
(() => {
    const id = browser.runtime.id;
    function sendAndReport(message, step) {
        const report = value => opener?.postMessage({ id, step, value }, "*");
        browser.runtime.sendMessage(message).then(report, error => report(`rejected: ${error.message}`));
    }
    if (location.pathname.endsWith(`/pending-injection-page-${id}`)) {
        sendAndReport("queue injection", "queued");
        return;
    }
    if (!location.pathname.endsWith(`/reload-pending-injection-page-${id}`)) return;

    browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
        if (message === "who") sendResponse("the load before");
    });
    addEventListener("message", event => {
        if (event.data?.reloadAndAsk === id) browser.runtime.sendMessage({ reloadAndAsk: event.data.report });
    });
    sendAndReport("ask", "listening");
})();
