// For each request that has the ID of this extension and a name in its URL, finds which page the listener reaches in the
// tab and the frame of the request, and keeps the events of the request in the order that they came in.
const probes = new Map();

function probe(name) {
    if (!probes.has(name)) {
        const entry = { events: [] };
        entry.reached = new Promise(resolve => (entry.resolveReached = resolve));
        entry.completed = new Promise(resolve => (entry.resolveCompleted = resolve));
        probes.set(name, entry);
    }
    return probes.get(name);
}

function probeOf(url) {
    const parameters = new URL(url).searchParams;
    return parameters.get("extension") === browser.runtime.id ? probe(parameters.get("probe")) : null;
}

const pageOf = url => new URL(url).searchParams.get("page");

async function whatIsReached({ tabId, frameId }) {
    const [tab, [scriptUrl], messageUrl] = await Promise.all([
        browser.tabs.get(tabId),
        browser.tabs.executeScript(tabId, { frameId, runAt: "document_start", code: "location.href" }),
        browser.tabs.sendMessage(tabId, "where", { frameId }),
    ]);
    return `tab ${pageOf(tab.url)}, script ${pageOf(scriptUrl)}, message ${pageOf(messageUrl)}`;
}

const filter = { urls: ["*://*.commit.localhost/*", browser.runtime.getURL("*")] };
browser.webRequest.onBeforeRequest.addListener(
    details => {
        const entry = probeOf(details.url);
        if (!entry) return {};
        entry.events.push("onBeforeRequest");
        entry.resolveReached(whatIsReached(details).catch(error => error.message));
        return {};
    },
    filter,
    ["blocking"]
);
for (const name of ["onBeforeSendHeaders", "onHeadersReceived"]) {
    browser.webRequest[name].addListener(
        details => {
            probeOf(details.url)?.events.push(name);
            return {};
        },
        filter,
        ["blocking"]
    );
}
browser.webRequest.onCompleted.addListener(details => {
    const entry = probeOf(details.url);
    entry?.events.push("onCompleted");
    entry?.resolveCompleted();
}, filter);

browser.runtime.onMessage.addListener(async ({ navigate, url, name, completes }) => {
    if (navigate !== undefined) {
        await browser.tabs.update(navigate, { url });
        return;
    }
    const entry = probe(name);
    const reached = await entry.reached;
    if (completes) await entry.completed;
    return [reached, entry.events.join(", ")];
});
