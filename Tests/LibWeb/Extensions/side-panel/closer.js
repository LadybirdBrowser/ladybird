(async () => {
    const mode = location.search.slice(1);
    const { id: windowId } = await browser.windows.getCurrent();
    if (mode === "window") return browser.sidePanel.close({ windowId });
    if (mode === "tab") {
        const [tab] = await browser.tabs.query({ active: true, windowId });
        return browser.sidePanel.close({ tabId: tab.id });
    }
    browser.action.onClicked.addListener(() => browser.sidebarAction[mode]());
    await browser.runtime.sendMessage({ armed: mode });
})();
