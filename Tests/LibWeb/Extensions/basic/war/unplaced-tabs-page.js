// Opens tabs and calls the tabs API for them as the page that embeds this one asks, while the browser holds those tabs
// out of their windows, and reports what it sees.
const targets = [];
const tabEvents = [];
const waiters = [];
const changed = () => waiters.splice(0).forEach(resolve => resolve());
const until = async condition => {
    while (!condition()) await new Promise(resolve => waiters.push(resolve));
};
browser.webNavigation.onCreatedNavigationTarget.addListener(details => {
    targets.push(details);
    changed();
});
browser.tabs.onCreated.addListener(tab => {
    tabEvents.push({ name: "onCreated", tabId: tab.id });
    changed();
});
browser.tabs.onRemoved.addListener(tabId => {
    tabEvents.push({ name: "onRemoved", tabId });
    changed();
});

let opened = null;
const openedByTabId = new Map();
let call = null;
let floods = [];
const describe = async promise => {
    try {
        return `resolved ${JSON.stringify(await promise)}`;
    } catch (error) {
        return `rejected: ${error.message}`;
    }
};

addEventListener("message", async event => {
    const { step, tabId, fn } = event.data;
    if (step === "open") {
        const url = browser.runtime.getURL(`war/exposed.txt?${crypto.randomUUID()}`);
        opened = window.open(url);
        await until(() => targets.some(target => target.url === url));
        const openedTabId = targets.find(target => target.url === url).tabId;
        openedByTabId.set(openedTabId, opened);
        parent.postMessage({ tabId: openedTabId }, "*");
    } else if (step === "close") {
        (tabId === undefined ? opened : openedByTabId.get(tabId)).close();
        parent.postMessage({}, "*");
    } else if (step === "call") {
        let settled = false;
        const promise = fn === "get" ? browser.tabs.get(tabId) : browser.tabs.remove(tabId);
        call = describe(promise.then(tab => (tab ? tab.id === tabId : tab))).then(result => {
            settled = true;
            return result;
        });
        // NB: The browser answers the calls of a page in order, so the call was taken once a later one is answered.
        await browser.tabs.getCurrent();
        parent.postMessage({ settled }, "*");
    } else if (step === "update") {
        const id = tabId ?? (await browser.tabs.getCurrent()).id;
        const { properties } = event.data;
        const matches = tab => Object.entries(properties).every(([key, value]) => tab[key] === value);
        call = describe(browser.tabs.update(id, properties).then(matches));
        await browser.tabs.getCurrent();
        parent.postMessage({ settled: await Promise.race([call, "pending"]) }, "*");
    } else if (step === "call-many") {
        // NB: A call that names several tabs, with the number of tabs that a move moved.
        const { tabIds } = event.data;
        const promise =
            fn === "move"
                ? browser.tabs.move(tabIds, { index: -1 }).then(tabs => tabs.length)
                : browser.tabs.remove(tabIds);
        call = describe(promise);
        await browser.tabs.getCurrent();
        parent.postMessage({ settled: await Promise.race([call, "pending"]) }, "*");
    } else if (step === "pending") {
        await browser.tabs.getCurrent();
        parent.postMessage({ settled: await Promise.race([call, "pending"]) }, "*");
    } else if (step === "result") {
        parent.postMessage({ result: await call }, "*");
    } else if (step === "unknown") {
        // NB: A tab that the browser never had is not one that a call waits for.
        const order = [];
        const get = describe(browser.tabs.get(999999999)).then(result => order.push("get") && result);
        await browser.tabs.query({}).then(() => order.push("query"));
        parent.postMessage({ order, result: await get }, "*");
    } else if (step === "frames") {
        const result = await describe(browser.webNavigation.getAllFrames({ tabId }).then(frames => frames.length));
        parent.postMessage({ result }, "*");
    } else if (step === "flood") {
        // NB: The browser holds 64 calls of a page that wait for tabs; one more fails at once.
        let settled = 0;
        let early = "none";
        floods = Array.from({ length: 65 }, () =>
            describe(browser.tabs.get(tabId).then(tab => tab.id === tabId)).then(result => {
                if (settled++ === 0) early = result;
                return result;
            })
        );
        await browser.tabs.getCurrent();
        parent.postMessage({ settled, early }, "*");
    } else if (step === "flood-finish") {
        const results = await Promise.all(floods);
        parent.postMessage({ resolved: results.filter(result => result === "resolved true").length }, "*");
    } else if (step === "finish") {
        const result = await call;
        if (fn === "remove" && result.startsWith("resolved"))
            await until(() => tabEvents.some(e => e.name === "onRemoved" && e.tabId === tabId));
        const events = tabEvents.filter(e => e.tabId === tabId).map(e => e.name);
        parent.postMessage({ result, events }, "*");
    }
});
browser.tabs.getCurrent().then(() => parent.postMessage({ ready: true }, "*"));
