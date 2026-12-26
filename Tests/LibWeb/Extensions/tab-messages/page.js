browser.runtime.onMessage.addListener(message => {
    if (!message.sendToOwnTab) return;
    return browser.tabs.getCurrent().then(tab => {
        browser.tabs.connect(tab.id, { name: "port from the page" });
        return browser.tabs.sendMessage(tab.id, { tell: "message from the page" });
    });
});

addEventListener("load", async () => {
    const tab = await browser.tabs.getCurrent();
    await browser.runtime
        .sendMessage({ start: true, tabId: tab.id })
        .catch(error => top.postMessage({ got: error.message }, "*"));
    top.postMessage({ done: true }, "*");
});

addEventListener("message", async ({ data }) => {
    if (!data.reload) return;
    const tab = await browser.tabs.getCurrent();
    browser.runtime.sendMessage({ reload: data.reload, tabId: tab.id });
});
