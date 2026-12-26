(async () => {
    const { browserAction, pageAction, tabs } = browser;
    const { id: tabId } = await tabs.getCurrent();
    const lines = [];
    async function report(action) {
        const title = await action.getTitle({ tabId });
        const popup = await action.getPopup({ tabId });
        lines.push(`${title}, popup: ${popup ? new URL(popup).search : "none"}`);
    }
    await report(browserAction);
    await report(pageAction);
    await pageAction.show(tabId);
    await pageAction.setTitle({ tabId, title: "Page override" });
    await browserAction.setPopup({ tabId, popup: "popup.html?custom" });
    await report(browserAction);
    await report(pageAction);
    await pageAction.hide(tabId);
    lines.push(
        `Hidden: ${!(await pageAction.isShown({ tabId }))}, toolbar enabled: ${await browserAction.isEnabled({ tabId })}`
    );
    await pageAction.show(tabId);
    await browserAction.setPopup({ tabId, popup: "" });
    await pageAction.setPopup({ tabId, popup: "" });
    await report(browserAction);
    await report(pageAction);
    const shown = await browser.pageAction.isShown({ tabId });
    if (!shown) {
        parent.postMessage({ lines, shown }, "*");
        return;
    }
    const clicks = [];
    chrome.pageAction.onClicked.addListener(tab => {
        clicks.push(["page", tab.id === tabId]);
        parent.postMessage({ pageClicked: true }, "*");
    });
    browser.browserAction.onClicked.addListener(tab => {
        clicks.push(["browser", tab.id === tabId]);
        parent.postMessage({ clicks }, "*");
    });
    const commands = await browser.commands.getAll();
    const shortcut = commands.find(command => command.name === "_execute_page_action").shortcut;
    parent.postMessage({ lines, shown, shortcut }, "*");
})();
