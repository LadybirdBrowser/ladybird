(async () => {
    const { id: tabId, windowId } = await browser.tabs.getCurrent();
    const api = browser.sidePanel;
    const result = promise =>
        promise.then(
            () => "resolved",
            error => error.message
        );
    browser.action.onClicked.addListener(async () => {
        const targets = [
            { windowId, tabId: -1 },
            { tabId: 2147483647 },
            { windowId: "x" },
            { windowId: "x", tabId },
            { windowId, tabId: "x" },
            { windowId, tabId: tabId + 0.5 },
        ];
        const opened = targets.map(target => result(api.open(target)));
        const closed = targets.map(target => result(api.close(target)));
        parent.postMessage({ opened: await Promise.all(opened), closed: await Promise.all(closed) }, "*");
    });
    parent.postMessage({ ready: true }, "*");
})();
