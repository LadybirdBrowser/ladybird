const changes = [];
const listener = state => changes.push(state);
const permission = { permissions: ["idle"] };

browser.browserAction.onClicked.addListener(async () => {
    parent.postMessage({ granted: await browser.permissions.request(permission) }, "*");
});

addEventListener("message", async ({ data }) => {
    if (data === "revoke" || data === "revokeAndStop") {
        const event = browser.idle.onStateChanged;
        const revoked = await browser.permissions.remove(permission);
        if (data === "revokeAndStop") event.removeListener(listener);
        parent.postMessage({ revoked }, "*");
        return;
    }
    if (data === "listen") browser.idle.onStateChanged.addListener(listener);
    if (data === "stop") browser.idle.onStateChanged.removeListener(listener);
    if (typeof data === "number") chrome.idle.setDetectionInterval(data);
    if (data === "query") {
        const [short, long] = await Promise.all([
            browser.idle.queryState(15),
            new Promise(resolve => chrome.idle.queryState(60, resolve)),
        ]);
        parent.postMessage({ result: [short, long] }, "*");
    } else {
        // Wait for earlier listener and interval changes to reach the Hub.
        await browser.idle.queryState(15);
        parent.postMessage({ changes: changes.splice(0) }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
