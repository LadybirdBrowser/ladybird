const modelPath = `/ubo-${location.hostname}/`;
const ourURLs = [`*://*/*${modelPath}*`];
const transparentGif = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
const secret = Math.random().toString(36).slice(2);
const cosmetic = { code: "#ad-banner { display: none !important; }", cssOrigin: "user", matchAboutBlank: true };
const fileName = details => new URL(details.url).pathname.split("/").pop();

let filters = null;
const filtersLoaded = (async () => {
    const list = "x".repeat(24 * 1024 * 1024);
    await browser.storage.local.set({
        list,
        filters: { cancel: ["ad.js"], pixel: ["pixel.gif"], neuter: ["tracker.js"], styleBlocked: ["target.html"] },
    });
    const stored = await browser.storage.local.get(["filters", "list"]);
    if (stored.list !== list) throw new Error("Incomplete list");
    filters = stored.filters;
    await browser.storage.local.remove("list");
})();

let filteredFrameId = null;
const blockedPerTab = new Map();
function countBlocked(details) {
    const blocked = blockedPerTab.get(details.tabId) ?? new Set();
    blocked.add(details.url);
    blockedPerTab.set(details.tabId, blocked);
    browser.browserAction.setBadgeText({ text: String(blocked.size), tabId: details.tabId });
}

function decide(details) {
    const name = fileName(details);
    if (details.type === "script" && filters.cancel.includes(name)) {
        countBlocked(details);
        return { cancel: true };
    }
    if (details.type === "image" && filters.pixel.includes(name)) {
        countBlocked(details);
        return { redirectUrl: transparentGif };
    }
    if (details.type === "script" && filters.neuter.includes(name)) {
        countBlocked(details);
        return { redirectUrl: browser.runtime.getURL(`noop.js?secret=${secret}`) };
    }
}

browser.webRequest.onBeforeRequest.addListener(
    details => filtersLoaded.then(() => decide(details)),
    { urls: ourURLs },
    ["blocking"]
);

let allowed = false;
let rejected = false;
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (new URL(details.url).searchParams.get("secret") === secret) {
            allowed = true;
            return;
        }
        rejected = true;
        return { cancel: true };
    },
    { urls: [browser.runtime.getURL("noop.js*")] },
    ["blocking"]
);

browser.webRequest.onHeadersReceived.addListener(
    details => {
        if (!filters?.styleBlocked.includes(fileName(details))) return;
        return {
            responseHeaders: [
                ...details.responseHeaders,
                { name: "Content-Security-Policy", value: "style-src 'none'" },
            ],
        };
    },
    { urls: ourURLs, types: ["main_frame", "sub_frame"] },
    ["blocking", "responseHeaders"]
);

let observed = false;
const sentHeaders = new Map();
browser.webRequest.onSendHeaders.addListener(
    details => {
        if (details.requestHeaders.length) observed = true;
        sentHeaders.set(details.requestId, details.requestHeaders);
    },
    { urls: ourURLs },
    ["requestHeaders", "extraHeaders"]
);
let everyRequestEnded = null;
for (const event of ["onBeforeRedirect", "onCompleted", "onErrorOccurred"])
    browser.webRequest[event].addListener(
        details => {
            sentHeaders.delete(details.requestId);
            if (!sentHeaders.size) everyRequestEnded?.();
        },
        { urls: ourURLs }
    );

let documentIP;
browser.webRequest.onResponseStarted.addListener(
    details => {
        if (fileName(details) === "target.html") documentIP = details.ip;
    },
    { urls: ourURLs, types: ["sub_frame"] }
);

browser.webNavigation.onBeforeNavigate.addListener(details => {
    if (!details.url.includes(modelPath)) return;
    const { hostname, pathname } = new URL(details.url);
    const common = {
        matches: [`*://${hostname}${pathname}`],
        allFrames: true,
        matchOriginAsFallback: true,
        runAt: "document_start",
    };
    browser.contentScripts.register({ ...common, world: "MAIN", js: [{ code: "window.uboScriptlet = true;" }] });
    browser.contentScripts.register({
        ...common,
        js: [{ code: "document.documentElement.dataset.uboIsolated = '1';" }],
    });
});

browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    const reply = promise => {
        promise.then(sendResponse, error => sendResponse({ failed: error.message }));
        return true;
    };
    if (message.type === "cosmetic") {
        if (sender.url.endsWith("/target.html")) filteredFrameId = sender.frameId;
        return reply(
            browser.tabs.insertCSS(sender.tab.id, { ...cosmetic, frameId: sender.frameId, runAt: "document_start" })
        );
    }
    if (message.type === "uncosmetic")
        return reply(browser.tabs.removeCSS(sender.tab.id, { ...cosmetic, frameId: filteredFrameId }));
    if (message.type === "records")
        return reply(
            (async () => {
                if (sentHeaders.size) await new Promise(resolve => (everyRequestEnded = resolve));
                return {
                    open: sentHeaders.size,
                    headers: observed,
                    loopback: ["127.0.0.1", "::1"].includes(documentIP),
                    allowed,
                    rejected,
                };
            })()
        );
    if (message.type === "badge") return reply(browser.browserAction.getBadgeText({ tabId: sender.tab.id }));
    if (message.type === "privacy")
        return reply(
            (async () => {
                const setting = browser.privacy.network.peerConnectionEnabled;
                await setting.set({ value: false });
                const details = await setting.get({});
                await setting.clear({});
                return [details.value, details.levelOfControl];
            })()
        );
});
