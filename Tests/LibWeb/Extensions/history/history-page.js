// Runs the calls of the history API that the test which framed this page asks for, and tells it of its events.
if (browser.history !== undefined) {
    // Changes made by the first listeners stay local to them.
    browser.history.onVisited.addListener(item => (item.title = "edited"));
    browser.history.onTitleChanged.addListener(item => (item.title = "edited"));
    browser.history.onVisitRemoved.addListener(removed => removed.urls.push("edited"));
    browser.history.onVisited.addListener(item => parent.postMessage({ visited: item }, "*"));
    chrome.history.onTitleChanged.addListener(item => parent.postMessage({ titleChanged: item }, "*"));
    browser.history.onVisitRemoved.addListener(removed => parent.postMessage({ removed }, "*"));
}
addEventListener("message", async event => {
    const { id, query, method = "search", optional = [], inherited = false } = event.data;
    try {
        if (browser.history === undefined) throw new Error("browser.history is undefined");
        const args = query === undefined ? [] : [inherited ? Object.create(query) : query];
        if (event.data.callback) optional.push(() => {});
        parent.postMessage({ id, result: await browser.history[method](...args, ...optional) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true, transitions: chrome.history?.TransitionType }, "*");
