addEventListener("message", async ({ data: { url, id } }) => {
    const { tabs, runtime } = browser;
    try {
        const loaded = new Promise(resolve => {
            tabs.onUpdated.addListener((tabId, change, tab) => {
                if (tabId === id && tab.url === url && change.status === "complete") resolve();
            });
        });
        await tabs.update(id, { url });
        await loaded;

        // Let executeScript finish before opening the dialog in the background tab.
        const blocked = new Promise(resolve => {
            runtime.onMessage.addListener((message, sender) => {
                if (sender.tab?.id === id && message.kind === "alerting") resolve();
            });
        });
        await tabs.executeScript(id, {
            code: 'setTimeout(() => { browser.runtime.sendMessage({ kind: "alerting" }); alert("waiting"); }, 0)',
        });
        await blocked;
        await tabs.discard(id);
        parent.postMessage(`discarded during alert: ${(await tabs.get(id)).discarded}`, "*");
    } catch (error) {
        parent.postMessage(error.message, "*");
    }
});
