// Reports the webRequest events of the WebSocket connections to the URLs that the fragment names, which the frames that
// it names open, once the last event of each arrived.
(async () => {
    const { urls, frames } = JSON.parse(decodeURIComponent(location.hash.substring(1)));
    const nameOf = url => Object.keys(urls).find(name => urls[name] === url);
    const filter = { urls: ["*://*.webrequest.localhost/*"], types: ["websocket"] };
    const events = {};
    const lastEventOf = {};
    const finished = Object.fromEntries(
        Object.keys(urls).map(name => [name, new Promise(resolve => (lastEventOf[name] = resolve))])
    );
    const header = (headers, name) => headers?.find(header => header.name.toLowerCase() === name)?.value;
    const describe = {
        onBeforeRequest: (details, name) =>
            `${details.type} ${details.method} document ${details.documentUrl === frames[name]} tab ${details.tabId >= 0}`,
        onBeforeSendHeaders: (details, name) =>
            `Origin ${header(details.requestHeaders, "origin") === new URL(frames[name]).origin}`,
        onSendHeaders: () => "",
        onHeadersReceived: details => `${details.statusCode} Upgrade ${header(details.responseHeaders, "upgrade")}`,
        onResponseStarted: details => `${details.statusCode}`,
        onCompleted: details => `${details.statusCode}`,
        onErrorOccurred: details => details.error,
    };
    for (const event of Object.keys(describe)) {
        const extraInfoSpec = {
            onBeforeSendHeaders: ["requestHeaders"],
            onHeadersReceived: ["responseHeaders"],
        }[event];
        browser.webRequest[event].addListener(
            details => {
                const name = nameOf(details.url);
                if (name === undefined) return;
                (events[name] ??= []).push(`${event} ${describe[event](details, name)}`.trimEnd());
                if (event === "onCompleted" || event === "onErrorOccurred") lastEventOf[name]();
            },
            filter,
            extraInfoSpec
        );
    }
    // NB: The listeners are added once the Hub answers a call that the page makes after them.
    await browser.runtime.sendMessage({ kind: "ping" });
    parent.postMessage("ready", "*");

    const lines = [];
    for (const name of Object.keys(urls)) {
        await finished[name];
        lines.push(`${name}:`);
        for (const line of events[name]) lines.push(`    ${line}`);
    }
    parent.postMessage(lines, "*");
})();

// Opens the page that the test names in a tab, and answers with the title that the page gives itself once it is done.
addEventListener("message", async event => {
    const url = event.data.cookiePage;
    if (url === undefined) return;
    // NB: The page may give itself its title before the tab's ID is known here.
    const titles = new Map();
    let check = () => {};
    browser.tabs.onUpdated.addListener((id, change) => {
        if (!change.title?.startsWith("cookie: ")) return;
        titles.set(id, change.title);
        check();
    });
    const tabId = (await browser.tabs.create({ url, active: false })).id;
    const title = new Promise(resolve => {
        check = () => {
            if (titles.has(tabId)) resolve(titles.get(tabId));
        };
        check();
    });
    const result = await title;
    await browser.tabs.remove(tabId);
    parent.postMessage({ result }, "*");
});
