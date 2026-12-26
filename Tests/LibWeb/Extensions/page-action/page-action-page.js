// Shows the page action of the extension for the tab of the test that framed this page, and tells it what it saw.
(async () => {
    const describe = async operation => {
        try {
            return JSON.stringify(await operation());
        } catch (error) {
            return `error: ${error.message}`;
        }
    };
    const tabId = (await browser.tabs.getCurrent()).id;
    const lines = [];
    lines.push(`chrome.action: ${typeof chrome.action}, chrome.browserAction: ${typeof chrome.browserAction}`);
    lines.push(`badge: ${typeof browser.pageAction.setBadgeText}`);
    lines.push(`shown: ${await describe(() => browser.pageAction.isShown({ tabId }))}`);
    lines.push(`no tab: ${await describe(() => browser.pageAction.show())}`);
    lines.push(`shown after invalid show(): ${await browser.pageAction.isShown({ tabId })}`);
    lines.push(`no tab in details: ${await describe(() => browser.pageAction.setTitle({ title: "Wrong" }))}`);
    lines.push(`no tab in getter: ${await describe(() => browser.pageAction.getTitle({}))}`);
    lines.push(`no details: ${await describe(() => browser.pageAction.isShown(tabId))}`);
    lines.push(`object instead of tab ID: ${await describe(() => browser.pageAction.hide({ tabId }))}`);
    await browser.pageAction.show(tabId);
    lines.push(`shown after show(): ${await describe(() => browser.pageAction.isShown({ tabId }))}`);
    lines.push(`title: ${await describe(() => browser.pageAction.getTitle({ tabId }))}`);
    browser.pageAction.onClicked.addListener(async () => {
        const permission = await describe(() => browser.permissions.request({ permissions: ["cookies"] }));
        parent.postMessage({ permission }, "*");
    });
    parent.postMessage({ lines }, "*");
})();
