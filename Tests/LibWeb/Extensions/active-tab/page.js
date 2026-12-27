// Has no host permission, so it may act on the tab of the test that framed this page only once the user invoked it there.
const inject = async tabId => {
    try {
        return JSON.stringify(await browser.tabs.executeScript(tabId, { code: "document.title" }));
    } catch (error) {
        return `error: ${error.message}`;
    }
};
browser.contextMenus.onClicked.addListener(async (info, tab) => {
    parent.postMessage({ clicked: info, tabUrl: tab.url, injectedInTab: await inject(tab.id) }, "*");
});
addEventListener("message", async event => {
    if (event.data.command === "inject") {
        parent.postMessage({ injected: await inject((await browser.tabs.getCurrent()).id) }, "*");
    } else if (event.data.command === "enable") {
        await browser.contextMenus.update("act", { enabled: event.data.enabled });
        parent.postMessage({ enabled: event.data.enabled }, "*");
    }
});
browser.contextMenus.create({ id: "act", title: "Act", contexts: ["all"] }, async () => {
    const { id } = await browser.tabs.getCurrent();
    browser.contextMenus.onShown.addListener((info, tab) => {
        if (tab?.id === id) parent.postMessage({ shown: info }, "*");
    });
    parent.postMessage({ ready: true }, "*");
});
