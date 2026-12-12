// Tells the page of the test which tab shows the options page, once it loaded.
(async () => {
    const tab = await browser.tabs.getCurrent();
    new BroadcastChannel("options").postMessage(tab.id);
})();
