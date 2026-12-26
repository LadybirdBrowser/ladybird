if (window === top) {
    // At browser startup a background script can run before the first window has been reported.
    const created = new Set();
    browser.windows.onCreated.addListener(window => created.add(window.id));
    let settled = 0;
    const observe = promise => promise.finally(() => ++settled);
    const results = Promise.all([
        observe(browser.windows.getCurrent({ populate: true })),
        observe(browser.windows.get(browser.windows.WINDOW_ID_CURRENT)),
        observe(browser.windows.getAll()),
        observe(browser.tabs.query({ currentWindow: true })),
        observe(browser.tabs.getZoom()),
        observe(browser.tabs.getZoomSettings()),
        observe(browser.tabs.detectLanguage()),
        observe(browser.tabs.update({ muted: false })),
    ]).then(
        ([current, byId, all, tabs, zoom, settings, language, updated]) => ({
            same: current.id === byId.id && all.some(window => window.id === current.id),
            tabs: tabs.map(tab => tab.id),
            populated: current.tabs.map(tab => tab.id),
            created: created.has(current.id),
            zoom: zoom === settings.defaultZoomFactor,
            language: typeof language,
            updated: updated.id,
        }),
        error => ({ error: error.message })
    );
    let lookup;
    browser.runtime.onMessage.addListener(async request => {
        if (request === "pending") return { settled };
        if (request === "result") return results;
        if (request === "lookup") return lookup;
        lookup = browser.tabs.get(request.tabId).then(
            tab => tab.id === request.tabId,
            () => false
        );
        // A later call that doesn't depend on a window tells us the Hub received the lookup.
        await browser.tabs.getCurrent();
        return true;
    });
} else {
    addEventListener("message", async event => {
        parent.postMessage(await browser.runtime.sendMessage(event.data), "*");
    });
    parent.postMessage({ ready: true }, "*");
}
