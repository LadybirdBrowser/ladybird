(async () => {
    if (location.search) return;
    const send = data => parent.postMessage(data, "*");
    const url = browser.runtime.getURL("war/unplaced.html?target");
    const target = new Promise(resolve => {
        browser.webNavigation.onCommitted.addListener(info => {
            if (info.url === url) resolve(info.tabId);
        });
    });
    const opened = window.open(url);
    const tabId = await target;
    const results = [];
    const track = promise =>
        promise.then(
            () => results.push("ok"),
            error => results.push(error.message.replace(String(tabId), "TAB"))
        );
    const calls = [
        track(browser.sidePanel.setOptions({ tabId, path: "panel.html?held" })),
        track(browser.sidebarAction.setTitle({ tabId, title: "Held" })),
    ];
    await browser.tabs.getCurrent();
    send({ settled: results.length });
    await Promise.all(calls);
    if (results.some(result => result !== "ok")) return send({ results: results.sort() });
    const { path } = await browser.sidePanel.getOptions({ tabId });
    const title = await browser.sidebarAction.getTitle({ tabId });
    opened.close();
    send({ results: results.sort(), path, title });
})().catch(error => parent.postMessage({ error: error.message }, "*"));
