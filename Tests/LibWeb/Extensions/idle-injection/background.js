browser.webNavigation.onCommitted.addListener(
    ({ url, tabId, frameId }) => {
        const params = new URL(url).searchParams;
        if (params.get("id") !== browser.runtime.id || params.has("replace")) return;
        browser.tabs.executeScript(tabId, {
            frameId,
            runAt: "document_idle",
            code: 'parent.postMessage({ injected: document.readyState }, "*")',
        });
    },
    { url: [{ hostEquals: "idle-injection.localhost" }] }
);

browser.webRequest.onBeforeRequest.addListener(
    ({ url, tabId, frameId }) => {
        if (new URL(url).searchParams.get("replace") !== browser.runtime.id) return;
        browser.tabs.executeScript(tabId, {
            frameId,
            runAt: "document_idle",
            code: 'parent.postMessage({ injected: document.documentElement.dataset.parsed ?? "no" }, "*")',
        });
        browser.tabs.executeScript(tabId, {
            frameId,
            runAt: "document_end",
            code: 'requestIdleCallback(() => parent.postMessage({ waiting: document.readyState }, "*"), { timeout: 500 })',
        });
    },
    { urls: ["http://idle-injection.localhost/*"], types: ["script"] }
);
