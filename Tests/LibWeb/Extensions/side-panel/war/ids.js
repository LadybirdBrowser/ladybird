(async () => {
    const { id: tabId, windowId } = await browser.tabs.getCurrent();
    const api = browser.sidePanel;
    const result = promise =>
        promise.then(
            () => "resolved",
            error => error.message
        );
    const check = async () => {
        const targets = [
            { windowId, tabId: -1 },
            { tabId: 2147483647 },
            { windowId: "x" },
            { windowId: "x", tabId },
            { windowId, tabId: "x" },
            { windowId, tabId: tabId + 0.5 },
            { windowId, tabId: { toJSON: () => undefined } },
            { tabId, windowId: { toJSON: () => windowId } },
        ];
        const opened = targets.map(target => result(api.open(target)));
        const closed = targets.map(target => result(api.close(target)));
        parent.postMessage({ opened: await Promise.all(opened), closed: await Promise.all(closed) }, "*");
    };
    browser.action.onClicked.addListener(() =>
        check().catch(error => parent.postMessage({ error: error.message }, "*"))
    );
    parent.postMessage({ ready: true }, "*");
})();
