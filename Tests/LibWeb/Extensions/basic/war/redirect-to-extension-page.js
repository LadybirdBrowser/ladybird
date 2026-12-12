// Fetches each URL of `fetches` that the page that embeds this one gives, and opens a tab with each URL of `urls`, which
// redirects to a page of the extension, and reports which page of the extension loaded before the tab finished loading.
addEventListener("message", async event => {
    const { id, urls, fetches } = event.data;
    const lines = [];
    // NB: The process of the extension may load each of its files, but a load that a redirect leads to gets only those
    //     that web_accessible_resources gives the origin of the URL that redirected.
    for (const [name, url] of Object.entries(fetches)) {
        const result = await fetch(url).then(
            response => `${response.status}`,
            () => "refused"
        );
        lines.push(`fetch from the extension ${name}: ${result}`);
    }
    const worker = new Worker("redirect-fetch-worker.js");
    const workerResults = await new Promise(resolve => {
        worker.onmessage = event => resolve(event.data);
        worker.postMessage(fetches);
    });
    worker.terminate();
    for (const [name, result] of Object.entries(workerResults))
        lines.push(`fetch from a worker of the extension ${name}: ${result}`);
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
