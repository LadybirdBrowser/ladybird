(async () => {
    const { id } = await browser.windows.getCurrent();
    const views = browser.extension.getViews({ type: "sidebar", windowId: id });
    const contexts = await browser.runtime.getContexts({ contextTypes: ["SIDE_PANEL"], windowIds: [id] });
    const tabs = await browser.tabs.query({});
    const windows = await browser.windows.getAll({ populate: true });
    const isPanel = tab => tab.url === location.href;
    await browser.runtime.sendMessage({
        panel: location.search,
        matchesManifest: location.href === browser.runtime.getManifest().sidebar_action.default_panel,
        listedAsTab: tabs.some(isPanel),
        listedInWindow: windows.some(window => window.tabs.some(isPanel)),
        windowId: id,
        onlyView: views.length === 1 && views[0] === window,
        outsideTabs: contexts.length === 1 && contexts[0].tabId === -1 && !(await browser.tabs.getCurrent()),
    });
})();

addEventListener("message", event => {
    if (event.data !== "open-link") return;
    const link = document.createElement("a");
    link.href = "target.html";
    link.target = "_blank";
    document.body.appendChild(link);
    link.click();
});
