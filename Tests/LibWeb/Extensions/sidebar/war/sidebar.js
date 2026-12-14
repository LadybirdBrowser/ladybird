browser.runtime.onMessage.addListener(message => parent.postMessage(message, "*"));
browser.tabs.getCurrent().then(tab => parent.postMessage({ ready: true, windowId: tab.windowId }, "*"));
addEventListener("message", async event => {
    if (event.source !== parent) return;
    if (event.data === "open-link") {
        browser.extension.getViews({ type: "sidebar" })[0].postMessage("open-link", "*");
    } else {
        const tabs = await browser.tabs.query({});
        parent.postMessage({ survived: tabs.some(tab => tab.id === event.data.target) }, "*");
    }
});
