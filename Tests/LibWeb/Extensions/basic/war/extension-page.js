// Reports what the extension namespace gives this page, which is in a frame, so that it is none of the views of the
// extension itself.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    const paths = windows => windows.map(view => view.location.pathname).join(", ");

    report(`chrome.extension: ${Object.keys(chrome.extension).sort().join(", ")}`);
    report(`browser.extension: ${Object.keys(browser.extension).sort().join(", ")}`);
    report(`inIncognitoContext: ${browser.extension.inIncognitoContext}`);
    report(`lastError: ${chrome.extension.lastError}`);
    report(`getURL: ${chrome.extension.getURL("/war/a.html") === browser.runtime.getURL("war/a.html")}`);
    report(`isAllowedIncognitoAccess: ${await browser.extension.isAllowedIncognitoAccess()}`);
    report(
        `isAllowedFileSchemeAccess: ${await new Promise(resolve => chrome.extension.isAllowedFileSchemeAccess(resolve))}`
    );

    // NB: The background page answers once its scripts ran.
    await browser.runtime.sendMessage({ kind: "ping" });
    const background = chrome.extension.getBackgroundPage();
    report(`getBackgroundPage(): ${background.location.pathname}`);
    report(`runtime.getBackgroundPage(): ${(await browser.runtime.getBackgroundPage()) === background}`);
    report(`getViews() has the background page: ${chrome.extension.getViews().includes(background)}`);
    report(`getViews() has this frame: ${chrome.extension.getViews().includes(window)}`);
    report(
        `getViews({ windowId: -2 }) has the background page: ${chrome.extension
            .getViews({ windowId: -2 })
            .includes(background)}`
    );
    report(`getViews({ type: "sidebar" }): ${chrome.extension.getViews({ type: "sidebar" }).length}`);

    const id = `?${crypto.randomUUID()}`;
    const ready = new Promise(resolve => (new BroadcastChannel(id).onmessage = resolve));
    const tab = await browser.tabs.create({ url: browser.runtime.getURL(`war/views-tab.html${id}`), active: false });
    await ready;
    const ownTab = view => view.location.search === id;
    report(`tab views: ${paths(chrome.extension.getViews({ type: "tab" }).filter(ownTab))}`);
    report(`views of the tab: ${paths(chrome.extension.getViews({ tabId: tab.id }))}`);
    report(`popups of the tab: ${chrome.extension.getViews({ tabId: tab.id, type: "popup" }).length}`);
    report(`views of another window: ${chrome.extension.getViews({ windowId: 12345 }).length}`);
    report(`views of a tab ID above any: ${chrome.extension.getViews({ tabId: 1e300 }).length}`);
    const contexts = await browser.runtime.getContexts({});
    const tabContexts = await browser.runtime.getContexts({ tabIds: [tab.id] });
    const [tabContext] = tabContexts;
    const [backgroundContext] = await new Promise(resolve =>
        chrome.runtime.getContexts({ contextTypes: ["BACKGROUND"] }, resolve)
    );
    report(`getContexts() has the background page: ${contexts.some(context => context.contextType === "BACKGROUND")}`);
    report(`getContexts() has this frame: ${contexts.some(context => context.documentUrl === location.href)}`);
    report(
        `context of the tab: ${tabContexts.length} ${tabContext.contextType} ${tabContext.documentUrl.endsWith(id)} ` +
            `frame ${tabContext.frameId}, window ${tabContext.windowId === tab.windowId}, ` +
            `origin ${tabContext.documentOrigin === location.origin}, incognito ${tabContext.incognito}`
    );
    report(
        `context of the background page: tab ${backgroundContext.tabId}, window ${backgroundContext.windowId}, ` +
            `ids ${backgroundContext.contextId === backgroundContext.documentId}`
    );
    report(
        `getContexts() by contextId: ${
            (await browser.runtime.getContexts({ contextIds: [tabContext.contextId] }))[0]?.tabId === tab.id
        }`
    );
    report(`getContexts() in private: ${(await browser.runtime.getContexts({ incognito: true })).length}`);
    report(`getContexts(): ${await browser.runtime.getContexts().catch(error => `error: ${error.message}`)}`);
    report(`getContexts() empty filter list: ${(await browser.runtime.getContexts({ frameIds: [] })).length}`);
    const invalid = [
        [],
        { tabId: tab.id },
        { tabIds: ["1"] },
        { frameIds: [1.5] },
        { documentIds: [0] },
        { contextTypes: ["TAB", "INVALID"] },
    ];
    for (const filter of invalid) {
        const rejected = await browser.runtime.getContexts(filter).then(
            () => false,
            () => true
        );
        report(`getContexts() rejects ${Object.keys(filter)[0] ?? "array"}: ${rejected}`);
    }
    await browser.tabs.remove(tab.id);
    parent.postMessage(lines, "*");
})();
