async function sendToTab(tabId, frameId, documentId) {
    browser.tabs.connect(tabId, { name: "port" });
    browser.tabs.connect(tabId, { name: "port to the frame", frameId });
    await browser.tabs.sendMessage(tabId, { tell: "message" });
    await browser.tabs.sendMessage(tabId, { tell: "message to the frame" }, { frameId });
    await browser.tabs.sendMessage(tabId, { tell: "message to the document" }, { documentId });
    await browser.tabs.sendMessage(tabId, { sendToOwnTab: true }, { frameId });
}

browser.runtime.onMessage.addListener(({ start, reload, tabId }, { frameId, documentId }) => {
    if (start) return sendToTab(tabId, frameId, documentId);
    if (reload) browser.storage.local.set({ report: reload, tabId }).then(() => browser.runtime.reload());
});

browser.storage.local.get(["report", "tabId"]).then(async ({ report, tabId }) => {
    if (!report) return;
    await browser.storage.local.clear();
    const message = await browser.tabs.sendMessage(tabId, { tell: "message after the reload" }).then(
        () => "answered",
        error => error.message
    );
    const port = await new Promise(resolve => {
        const port = browser.tabs.connect(tabId, { name: "port after the reload" });
        port.onMessage.addListener(resolve);
        port.onDisconnect.addListener(() => resolve("disconnected"));
    });
    fetch(report, { method: "POST", mode: "no-cors", body: `message: ${message}\nport: ${port}` });
});
