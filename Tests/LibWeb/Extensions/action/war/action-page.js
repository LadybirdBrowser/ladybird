// Runs the commands of the test that framed this page with the action API, in the tab of the test, and answers each
// with its lines.
const describe = async promise => {
    try {
        return JSON.stringify(await promise);
    } catch (error) {
        return `error: ${error.message}`;
    }
};

const commands = {
    async listen(tabId) {
        browser.action.onClicked.addListener((tab, info) =>
            parent.postMessage({ clicked: `tab ${tab.id === tabId}, button ${info.button}` }, "*")
        );
        return [];
    },
    async popup(tabId) {
        const lines = [`popup: ${await describe(browser.action.getPopup({ tabId }))}`];
        await browser.action.setPopup({ popup: browser.runtime.getURL("war/action-page.html?popup"), tabId });
        lines.push(`popup of the tab: ${await describe(browser.action.getPopup({ tabId }))}`);
        lines.push(`global popup: ${await describe(browser.action.getPopup({}))}`);
        lines.push(`outside popup: ${await describe(browser.action.setPopup({ popup: "https://example.com/" }))}`);
        lines.push(`missing tab: ${await describe(browser.action.setPopup({ popup: "", tabId: 1e9 }))}`);
        lines.push(`window: ${await describe(browser.action.getPopup({ windowId: 1 }))}`);
        return lines.map(line => line.replaceAll(location.origin, "<base>"));
    },
    async "no popup"(tabId) {
        await browser.action.setPopup({ popup: "", tabId });
        return [`popup: ${await describe(browser.action.getPopup({ tabId }))}`];
    },
    // A tab that the extension set a popup for forgets it as it navigates to another document.
    async "other tab"() {
        // NB: The listener is there before the tab can load, and waits for the document of the URL to load.
        const loaded = url =>
            new Promise(resolve => {
                const listener = (id, change, tab) => {
                    if (tab.url !== url || change.status !== "complete") return;
                    browser.tabs.onUpdated.removeListener(listener);
                    resolve();
                };
                browser.tabs.onUpdated.addListener(listener);
            });
        const firstUrl = browser.runtime.getURL("war/action-page.html?first");
        const first = loaded(firstUrl);
        const tab = await browser.tabs.create({ url: firstUrl, active: false });
        await first;
        await browser.action.setPopup({ popup: "war/action-page.html?other", tabId: tab.id });
        const lines = [`other tab: ${await describe(browser.action.getPopup({ tabId: tab.id }))}`];
        const navigatedUrl = browser.runtime.getURL("war/action-page.html?navigated");
        const navigated = loaded(navigatedUrl);
        await browser.tabs.update(tab.id, { url: navigatedUrl });
        await navigated;
        lines.push(`after navigation: ${await describe(browser.action.getPopup({ tabId: tab.id }))}`);
        await browser.tabs.remove(tab.id);
        lines.push(
            `after close: ${(await describe(browser.action.getPopup({ tabId: tab.id }))).replace(tab.id, "<id>")}`
        );
        return lines.map(line => line.replaceAll(location.origin, "<base>"));
    },
};

if (location.search === "") {
    addEventListener("message", async event => {
        const tab = await browser.tabs.getCurrent();
        const lines = await commands[event.data](tab.id);
        parent.postMessage({ command: event.data, lines }, "*");
    });
    parent.postMessage({ ready: true }, "*");
}
