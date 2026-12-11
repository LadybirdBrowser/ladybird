// Opens a tab with each URL that the page that embeds this one gives, which redirects to a page of the extension, and
// reports which page of the extension loaded before the tab finished loading.
addEventListener("message", async event => {
    const { id, urls } = event.data;
    const lines = [];
    let loadedPages = [];
    let complete = null;
    // NB: Other copies of the test open tabs of the same extension at the same time, so only the pages whose query is
    //     the ID of this copy count.
    browser.runtime.onMessage.addListener(message => {
        if (message.kind === "redirect target loaded" && message.query === `?${id}`) loadedPages.push(message.path);
    });
    browser.tabs.onUpdated.addListener((tabId, changeInfo) => {
        if (changeInfo.status === "complete") complete?.(tabId);
    });
    for (const name of Object.keys(urls)) {
        loadedPages = [];
        let tabId = null;
        const completed = new Promise(resolve => {
            complete = id => {
                if (id === tabId) resolve();
            };
        });
        tabId = (await browser.tabs.create({ url: urls[name], active: false })).id;
        await completed;
        // NB: The page of the extension asks the Hub before its load completes, and the Hub answers in order.
        await browser.runtime.sendMessage({ kind: "ping" });
        lines.push(`${name}: ${loadedPages.length === 0 ? "nothing" : loadedPages.join(", ")}`);
        await browser.tabs.remove(tabId);
    }
    parent.postMessage(lines, "*");
});
