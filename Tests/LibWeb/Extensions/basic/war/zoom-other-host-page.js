// Zooms a tab of the URL that the page that embeds this one gives, and reports the zoom of the tab of that page before
// and after.
addEventListener("message", async event => {
    const completed = new Set();
    let waiter = null;
    browser.tabs.onUpdated.addListener((tabId, changeInfo) => {
        if (changeInfo.status !== "complete") return;
        completed.add(tabId);
        waiter?.();
    });

    const ownTab = await browser.tabs.getCurrent();
    const tab = await browser.tabs.create({ url: event.data, active: false });
    while (!completed.has(tab.id)) await new Promise(resolve => (waiter = resolve));

    const before = await browser.tabs.getZoom(ownTab.id);
    await browser.tabs.setZoom(tab.id, 2);
    const after = await browser.tabs.getZoom(ownTab.id);
    // NB: The zoom is that of the host of the tab, which outlives the tab unless it goes back to the default.
    await browser.tabs.setZoom(tab.id, 0);
    await browser.tabs.remove(tab.id);
    parent.postMessage({ before, after }, "*");
});
