// Runs the search that the parent asks for, and reports how the call settled and which URL the search loads. The
// request never leaves the browser, as the listener cancels it, and the tab that it opened closes. Other copies of the
// test search at the same time, so each waits for the request of its own search, whose text has the token.
let token = null;
let onSearchRequest = () => {};
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (token !== null && details.url.includes(token)) onSearchRequest(details);
        return { cancel: true };
    },
    { urls: ["*://www.mojeek.com/*"], types: ["main_frame"] },
    ["blocking"]
);

addEventListener("message", async event => {
    const { name, properties } = event.data;
    if (name === "get") {
        let engines;
        try {
            engines = await browser.search.get();
        } catch (error) {
            parent.postMessage(`rejected ${error.message}`, "*");
            return;
        }
        const mojeek = JSON.stringify(engines.find(engine => engine.name === "Mojeek"));
        const defaults = engines.filter(engine => engine.isDefault).length;
        parent.postMessage(`resolved ${engines.length} engines, ${mojeek}, ${defaults} default`, "*");
        return;
    }
    token = event.data.token;
    const searched = new Promise(resolve => (onSearchRequest = resolve));
    let result;
    try {
        result = `resolved ${await browser.search[name](properties)}`;
    } catch (error) {
        parent.postMessage(`rejected ${error.message}`, "*");
        return;
    }
    const details = await searched;
    await browser.tabs.remove(details.tabId);
    parent.postMessage(`${result}, loads ${details.url}`, "*");
});
// NB: The listener is added once the Hub answers a call that the page makes after it.
browser.runtime.getPlatformInfo().then(() => parent.postMessage("ready", "*"));
