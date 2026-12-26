// Opens, loads, reloads and closes tabs, with the URLs that the page that embeds this one gives, and reports what it
// sees of them.
addEventListener("message", async event => {
    const { id, first, second, hidden, width, height } = event.data;
    const lines = [];
    const report = line => lines.push(line);
    const describe = async promise => {
        try {
            return await promise;
        } catch (error) {
            return `error: ${error.message}`;
        }
    };

    const invalidCall = async call => {
        let synchronous = true;
        try {
            const result = call();
            synchronous = false;
            await result;
            return "accepted";
        } catch (error) {
            return `${synchronous ? "sync" : "async"} ${error.name}`;
        }
    };

    // NB: Other copies of this page may open tabs at the same time, so each copy looks only at the tabs it opened.
    const ownTabs = new Set();
    const events = [];
    const waiters = [];
    const record = (name, tabId, details) => {
        events.push({ name, tabId, details });
        for (const waiter of [...waiters]) {
            if (waiter.predicate(name, tabId, details)) {
                waiters.splice(waiters.indexOf(waiter), 1);
                waiter.resolve(details);
            }
        }
    };
    // Waits for an event that the predicate matches, which may have come already unless only a later one counts.
    const waitFor = (predicate, { onlyLater = false } = {}) =>
        new Promise(resolve => {
            const event = onlyLater ? undefined : events.find(each => predicate(each.name, each.tabId, each.details));
            if (event) resolve(event.details);
            else waiters.push({ predicate, resolve });
        });
    const complete = (tabId, url) =>
        waitFor(
            (name, eventTabId, details) =>
                name === "onUpdated" &&
                eventTabId === tabId &&
                details.tab.status === "complete" &&
                details.tab.url === url
        );

    browser.tabs.onCreated.addListener(tab => record("onCreated", tab.id, { tab }));
    browser.tabs.onUpdated.addListener((tabId, changeInfo, tab) => record("onUpdated", tabId, { changeInfo, tab }));
    browser.tabs.onRemoved.addListener((tabId, removeInfo) => record("onRemoved", tabId, { removeInfo }));
    browser.tabs.onZoomChange.addListener(info => record("onZoomChange", info.tabId, info));
    browser.webRequest.onBeforeRequest.addListener(details => record("onBeforeRequest", details.tabId, details), {
        urls: ["*://a.webrequest.localhost/*"],
    });

    const current = await browser.tabs.getCurrent();
    report(`getCurrent: tab ${typeof current.id}, url ${"url" in current ? "seen" : "hidden"}`);
    report(`tab size matches the viewport: ${current.width === width && current.height === height}`);
    const activeTabs = await browser.tabs.query({ active: true, currentWindow: true });
    report(`active in the current window: ${current.active}, ${activeTabs.some(each => each.id === current.id)}`);

    // Non-finite IDs must not turn into null and select the current tab.
    const rejected = async promise =>
        promise.then(
            () => false,
            () => true
        );
    report(`NaN tab ID rejected: ${await rejected(browser.tabs.update(NaN, { muted: true }))}`);
    const reread = await browser.tabs.get(current.id);
    report(`current tab unchanged: ${reread.mutedInfo.muted === current.mutedInfo.muted}`);
    report(`infinite tab ID rejected: ${await rejected(browser.tabs.getZoom(Infinity))}`);
    report(`infinite window ID rejected: ${await rejected(browser.tabs.query({ windowId: -Infinity }))}`);

    const tab = await browser.tabs.create({ url: first, active: false });
    ownTabs.add(tab.id);
    report(`create: ${typeof tab.id}, ${typeof tab.index}, ${typeof tab.windowId}`);
    const loaded = await complete(tab.id, first);
    report(`loaded: ${loaded.tab.title.replace(id, "ID")}`);
    await waitFor((name, tabId) => name === "onCreated" && tabId === tab.id);
    report("onCreated: seen");
    const request = await waitFor((name, tabId, details) => name === "onBeforeRequest" && details.url === first);
    report(`request: ${request.type}, tab ${request.tabId === tab.id ? "of the tab" : request.tabId}`);
    const fetched = `${second}?fetched`;
    await fetch(fetched, { mode: "no-cors" });
    const fetchRequest = await waitFor((name, tabId, details) => name === "onBeforeRequest" && details.url === fetched);
    report(
        `fetch: ${fetchRequest.type}, tab ${fetchRequest.tabId === current.id ? "of this page" : fetchRequest.tabId}`
    );

    const got = await browser.tabs.get(tab.id);
    report(`language of first page: ${await browser.tabs.detectLanguage(tab.id)}`);
    report(`get: ${got.url === first}, ${got.title.replace(id, "ID")}, ${got.status}`);
    const byUrl = await browser.tabs.query({ url: "*://a.webrequest.localhost/*" });
    const byTitle = await browser.tabs.query({ title: `${id} *` });
    report(
        `query: by URL ${byUrl.filter(each => each.id === tab.id).length}, by title ${byTitle.map(each => each.id === tab.id)}`
    );

    const properties = ["status"];
    const statusUpdates = [];
    const onStatus = (tabId, changes) => {
        if (tabId === tab.id) statusUpdates.push(changes);
    };
    browser.tabs.onUpdated.addListener(onStatus, { properties });
    properties.push("mutedInfo");
    chrome.tabs.onUpdated.addListener(onStatus);

    const updated = await browser.tabs.update(tab.id, { url: second, loadReplace: false });
    report(`update: ${updated.id === tab.id}`);
    report(`updated: ${(await complete(tab.id, second)).tab.title.replace(id, "ID")}`);

    const reloaded = waitFor(
        (name, tabId, details) => name === "onUpdated" && tabId === tab.id && details.changeInfo.status === "complete",
        { onlyLater: true }
    );
    await browser.tabs.reload(tab.id);
    await reloaded;
    report("reload: complete");

    // NB: A tab moves in its session history, which here holds the first page and then the second.
    const traversed = url =>
        waitFor(
            (name, tabId, details) =>
                name === "onUpdated" &&
                tabId === tab.id &&
                details.tab.status === "complete" &&
                details.tab.url === url,
            { onlyLater: true }
        );
    let arrived = traversed(first);
    await browser.tabs.goBack(tab.id);
    await arrived;
    arrived = traversed(second);
    await browser.tabs.goForward(tab.id);
    await arrived;
    report("goBack and goForward: complete");

    // NB: The zoom is that of the host of a tab, so each copy of this page zooms a tab of a host of its own.
    const zoomUrl = new URL(first);
    zoomUrl.hostname = `zoom-${id}.localhost`;
    const zoomTab = await browser.tabs.create({ url: zoomUrl.href, active: false });
    ownTabs.add(zoomTab.id);
    await waitFor(
        (name, tabId, details) =>
            name === "onUpdated" && tabId === zoomTab.id && details.changeInfo.status === "complete"
    );
    const zooms = [await browser.tabs.getZoom(zoomTab.id)];
    for (const zoom of [1.5, 0]) {
        await browser.tabs.setZoom(zoomTab.id, zoom);
        if (zoom === 1.5) {
            const zoomed = await browser.tabs.get(zoomTab.id);
            report(
                `zoom keeps the tab size: ${zoomed.width > 0 && zoomed.width === zoomTab.width && zoomed.height === zoomTab.height}`
            );
        }
        zooms.push(await browser.tabs.getZoom(zoomTab.id));
    }
    report(`zoom: ${zooms}, out of range: ${await describe(browser.tabs.setZoom(zoomTab.id, 9))}`);
    const zoomed = await waitFor(
        (name, tabId, details) => name === "onZoomChange" && tabId === zoomTab.id && details.newZoomFactor === 1.5
    );
    report(`onZoomChange: ${zoomed.oldZoomFactor} to ${zoomed.newZoomFactor}, ${zoomed.zoomSettings.scope}`);
    report(
        `zoom settings: ${JSON.stringify(await browser.tabs.getZoomSettings(tab.id))}, manual: ${await describe(
            browser.tabs.setZoomSettings(tab.id, { mode: "manual" })
        )}`
    );
    // A listener editing its copy of the update must not change which filters match it.
    browser.tabs.onUpdated.addListener((tabId, changes, updatedTab) => {
        if (tabId !== tab.id || !changes.mutedInfo) return;
        updatedTab.url = first;
        changes.mutedInfo.muted = false;
    });
    const matchingUpdates = new Set();
    const listen = (name, filter) =>
        browser.tabs.onUpdated.addListener((tabId, changes) => {
            if (tabId === tab.id && changes.mutedInfo) matchingUpdates.add(name);
        }, filter);
    listen("tab", { tabId: tab.id });
    listen("other tab", { tabId: current.id });
    listen("current window", { windowId: browser.windows.WINDOW_ID_CURRENT });
    listen("window", { windowId: tab.windowId });
    listen("other window", { windowId: tab.windowId + 1 });
    listen("store", { cookieStoreId: tab.cookieStoreId });
    listen("other store", { cookieStoreId: "firefox-private" });
    listen("url", { urls: [first, "*://a.webrequest.localhost/*/tab-second-*"], properties: ["mutedInfo"] });
    listen("other url", { urls: [first] });
    listen("wrong tab for url", { urls: [second], tabId: current.id });
    listen("combined", { tabId: tab.id, windowId: tab.windowId, properties: ["mutedInfo"] });
    listen("wrong property", { tabId: tab.id, properties: ["status"] });
    const unchanged = await browser.tabs.update(tab.id, { muted: false });
    report(`no change in mute state: ${JSON.stringify(unchanged.mutedInfo)}`);
    const muted = await browser.tabs.update(tab.id, { muted: true });
    const mutedTabs = await browser.tabs.query({ muted: true });
    report(`muted: ${muted.mutedInfo.muted}, query ${mutedTabs.some(each => each.id === tab.id)}`);
    const mutedUpdate = await waitFor(
        (name, tabId, details) => name === "onUpdated" && tabId === tab.id && "mutedInfo" in details.changeInfo
    );
    const mutedByUs = info => info.reason === "extension" && info.extensionId === browser.runtime.id;
    report(
        `onUpdated mutedInfo: muted ${mutedUpdate.changeInfo.mutedInfo.muted}, by us ${mutedByUs(mutedUpdate.changeInfo.mutedInfo)}`
    );
    report(
        `muted by us: ${[muted, mutedUpdate.tab, mutedTabs.find(each => each.id === tab.id)].every(each => mutedByUs(each.mutedInfo))}`
    );

    report(
        `onUpdated properties: complete ${statusUpdates.some(change => change.status === "complete")}, only status ${statusUpdates.every(change => Object.keys(change).join() === "status")}`
    );
    report(
        `onUpdated current window: ${matchingUpdates.delete("current window") === (current.windowId === tab.windowId)}`
    );
    report(`onUpdated filters: ${[...matchingUpdates].sort().join(", ")}`);
    browser.tabs.onUpdated.removeListener(onStatus);
    for (const [description, filter] of [
        ["invalid property", { properties: ["bogus"] }],
        ["invalid URL", { urls: [42] }],
        ["empty properties", { properties: [] }],
        ["empty URLs", { urls: [] }],
        ["unknown key", { url: [first] }],
    ]) {
        try {
            browser.tabs.onUpdated.addListener(onStatus, filter);
        } catch (error) {
            report(
                `onUpdated ${description}: ${error.name}, registered ${browser.tabs.onUpdated.hasListener(onStatus)}`
            );
        }
        browser.tabs.onUpdated.removeListener(onStatus);
    }

    await browser.tabs.update(tab.id, { muted: false });
    const unmuted = (await browser.tabs.get(tab.id)).mutedInfo;
    report(`unmuted: muted ${unmuted.muted}, by us ${mutedByUs(unmuted)}`);

    const discardChanges = [];
    browser.tabs.onUpdated.addListener(
        (tabId, change, tab) => discardChanges.push([change.autoDiscardable, tab.autoDiscardable]),
        { tabId: tab.id, properties: ["autoDiscardable"] }
    );
    const kept = await browser.tabs.update(tab.id, { autoDiscardable: false });
    await browser.tabs.update(tab.id, { autoDiscardable: false });
    const inQuery = async autoDiscardable =>
        (await browser.tabs.query({ autoDiscardable })).some(each => each.id === tab.id);
    report(
        `autoDiscardable: ${kept.autoDiscardable}, in false: ${await inQuery(false)}, in true: ${await inQuery(true)}`
    );
    report(`invalid autoDiscardable: ${await describe(browser.tabs.update(tab.id, { autoDiscardable: 1 }))}`);
    await browser.tabs.executeScript(tab.id, { code: 'sessionStorage.setItem("test", "original")' });
    const copy = await browser.tabs.duplicate(tab.id, { active: false });
    ownTabs.add(copy.id);
    report(`autoDiscardable in duplicate: ${copy.autoDiscardable}`);
    await browser.tabs.update(tab.id, { autoDiscardable: true });
    report(`autoDiscardable restored: ${await inQuery(true)}, events: ${JSON.stringify(discardChanges)}`);
    report(`duplicate: ${copy.id !== tab.id}, ${(await complete(copy.id, second)).tab.title.replace(id, "ID")}`);
    const [length] = await browser.tabs.executeScript(copy.id, { code: "history.length" });
    report(`duplicate history length: ${length}`);
    const readStorage = async tabId =>
        (await browser.tabs.executeScript(tabId, { code: 'sessionStorage.getItem("test")' }))[0];
    report(`duplicate storage: ${await readStorage(copy.id)}`);
    await browser.tabs.executeScript(copy.id, { code: 'sessionStorage.setItem("test", "copy")' });
    report(`updated copy: ${await readStorage(copy.id)}, original: ${await readStorage(tab.id)}`);
    if (length === 2) {
        await browser.tabs.goBack(copy.id);
        const back = await complete(copy.id, first);
        report(
            `back in duplicate: ${back.tab.title.replace(id, "ID")}, original unchanged: ${(await browser.tabs.get(tab.id)).url === second}`
        );
    }
    // Already ungrouped tabs still accept ungroup(), individually or as a list.
    report(`ungroup: ${await describe(browser.tabs.ungroup(tab.id))}`);
    report(`ungroup several: ${await describe(chrome.tabs.ungroup([tab.id, copy.id, tab.id]))}`);
    report(`ungroup empty: ${await invalidCall(() => browser.tabs.ungroup([]))}`);
    report(`ungroup missing: ${await describe(browser.tabs.ungroup([tab.id, 999999]))}`);
    // A headless window's only tab is active, so discard() leaves it loaded.
    report(`discard none: ${await describe(browser.tabs.discard([]))}`);
    report(`discard missing: ${await describe(browser.tabs.discard([copy.id, 999999]))}`);
    report(
        `discard active: ${await describe(browser.tabs.discard([copy.id]))}, discarded: ${(await browser.tabs.get(copy.id)).discarded}, warmup: ${await describe(browser.tabs.warmup(copy.id))}`
    );
    report(`language of second page: ${await browser.tabs.detectLanguage(tab.id)}`);
    await browser.tabs.executeScript(tab.id, { code: 'document.documentElement.lang = "fr"' });
    report(`declared language without body text: ${await browser.tabs.detectLanguage(tab.id)}`);
    await browser.tabs.executeScript(tab.id, { code: 'document.documentElement.lang = "extended"' });
    report(`long language subtag: ${await browser.tabs.detectLanguage(tab.id)}`);
    report(`language after going back: ${await browser.tabs.detectLanguage(copy.id)}`);

    // Replacing the second entry should leave the first one reachable with a single Back.
    const replacement = `${second}?replacement`;
    await browser.tabs.update(tab.id, { url: replacement, loadReplace: true });
    await complete(tab.id, replacement);
    const [afterReplace] = await browser.tabs.executeScript(tab.id, { code: "history.length" });
    report(`history length after loadReplace: ${afterReplace}`);
    if (afterReplace === 2) {
        const back = traversed(first);
        await browser.tabs.goBack(tab.id);
        report(`back after loadReplace: ${(await back).tab.title.replace(id, "ID")}`);
    }
    report(`invalid loadReplace: ${await describe(browser.tabs.update(tab.id, { loadReplace: 1 }))}`);

    report(`captureVisibleTab: ${await describe(browser.tabs.captureVisibleTab())}`);
    report(`toggleReaderMode: ${await describe(browser.tabs.toggleReaderMode(tab.id))}`);
    report(`saveAsPDF: ${await describe(browser.tabs.saveAsPDF({}))}, hide: ${typeof browser.tabs.hide}`);
    let printed = "returned";
    try {
        browser.tabs.print();
    } catch (error) {
        printed = `error: ${error.message}`;
    }
    report(`print: ${printed}, moveInSuccession: ${await describe(browser.tabs.moveInSuccession([tab.id]))}`);

    // NB: The extension has no host permission for the URL of this tab.
    const urlMatches = new Set();
    browser.tabs.onUpdated.addListener(tabId => urlMatches.add(tabId), { urls: ["<all_urls>"] });
    const hiddenTab = await browser.tabs.create({ url: hidden, active: false });
    ownTabs.add(hiddenTab.id);
    await waitFor(
        (name, tabId, details) =>
            name === "onUpdated" && tabId === hiddenTab.id && details.changeInfo.status === "complete"
    );
    const hiddenDetails = await browser.tabs.get(hiddenTab.id);
    report(`hidden: url ${"url" in hiddenDetails}, title ${"title" in hiddenDetails}, status ${hiddenDetails.status}`);
    report(`language without page access: ${await browser.tabs.detectLanguage(hiddenTab.id)}`);
    const hiddenUpdates = events.filter(each => each.name === "onUpdated" && each.tabId === hiddenTab.id);
    report(
        `hidden updates: ${hiddenUpdates.some(each => "url" in each.details.changeInfo || "title" in each.details.changeInfo)}`
    );
    report(`hidden URL matched an onUpdated filter: ${urlMatches.has(hiddenTab.id)}`);
    report(`hidden query: ${(await browser.tabs.query({ title: `${id} *` })).some(each => each.id === hiddenTab.id)}`);

    const removed = Promise.all(
        [...ownTabs].map(tabId => waitFor((name, eventTabId) => name === "onRemoved" && eventTabId === tabId))
    );
    await browser.tabs.remove([...ownTabs]);
    report(`removed: ${(await removed).map(details => details.removeInfo.isWindowClosing)}`);
    report(`get removed: ${(await describe(browser.tabs.get(tab.id))).replace(tab.id, "N")}`);

    // A tab used to choose the window is only an opener when create() names it as such.
    const opener = await browser.tabs.create({ windowId: current.windowId, active: false, url: "about:blank" });
    report(`implicit opener: ${opener.openerTabId}`);
    const child = await browser.tabs.create({ openerTabId: opener.id, active: false, muted: true, url: "about:blank" });
    const creation = await waitFor((name, tabId) => name === "onCreated" && tabId === child.id);
    const createdMuted = [child, creation.tab, await browser.tabs.get(child.id)].every(
        tab => tab.mutedInfo.muted && mutedByUs(tab.mutedInfo)
    );
    report(`muted on creation: ${createdMuted}`);
    report(`opener at creation: ${child.openerTabId === opener.id}, event: ${creation.tab.openerTabId === opener.id}`);
    report(`opener in get: ${(await browser.tabs.get(child.id)).openerTabId === opener.id}`);
    const queryByOpener = openerTabId => browser.tabs.query({ openerTabId });
    const children = await queryByOpener(opener.id);
    report(`query by opener: ${children.length === 1 && children[0].id === child.id}`);
    report(`query by TAB_ID_NONE: ${(await queryByOpener(browser.tabs.TAB_ID_NONE)).length}`);
    await browser.tabs.remove(opener.id);
    report(`opener after close: ${(await browser.tabs.get(child.id)).openerTabId}`);
    const clearedOpeners = events
        .filter(
            ({ name, tabId, details }) =>
                name === "onUpdated" && tabId === child.id && "openerTabId" in details.changeInfo
        )
        .map(({ details }) => details.changeInfo.openerTabId);
    report(`child opener updates: ${clearedOpeners.join(", ")}`);
    report(`query after close: ${(await queryByOpener(opener.id)).length}`);
    const duplicate = await browser.tabs.duplicate(child.id, { active: false });
    report(`duplicate kept mute: ${duplicate.mutedInfo.muted && mutedByUs(duplicate.mutedInfo)}`);
    await browser.tabs.remove([child.id, duplicate.id]);

    report(`remove none: ${await describe(browser.tabs.remove([]))}`);
    report(`get not a tab: ${await invalidCall(() => browser.tabs.get(-5))}`);
    report(`create javascript: ${await describe(browser.tabs.create({ url: "javascript:void 0" }))}`);
    // Only a UI pins and moves tabs, so where none reports windows, as here, a tab opens without the pin and the index,
    // and tells so.
    const placed = async properties => {
        const created = await describe(browser.tabs.create({ url: "about:blank", active: false, ...properties }));
        if (typeof created === "string") return created;
        await browser.tabs.remove(created.id);
        return `in the window: ${created.windowId === current.windowId}, pinned: ${created.pinned}`;
    };
    report(`create from the opener: ${await placed({ openerTabId: current.id })}`);
    report(`create in the window: ${await placed({ windowId: current.windowId, openerTabId: current.id })}`);
    report(`create from no tab: ${await placed({ openerTabId: -5 })}`);
    report(`create in no window: ${await placed({ windowId: 999999 })}`);
    report(`create with invalid mute state: ${await placed({ muted: 1 })}`);
    report(`create with title: ${await placed({ title: "Not discarded" })}`);
    report(`create with invalid title: ${await placed({ title: 12 })}`);
    report(`invalid discarded: ${await placed({ discarded: "yes" })}`);
    report(`discarded new tab: ${await placed({ discarded: true, url: null })}`);
    report(`discarded about:blank: ${await placed({ discarded: true })}`);
    report(`discarded active: ${await placed({ discarded: true, url: first, active: true })}`);
    report(`discarded pinned: ${await placed({ discarded: true, url: first, pinned: true })}`);
    report(`create without cookies permission: ${await placed({ cookieStoreId: "firefox-default" })}`);
    report(`create pinned: ${await placed({ pinned: true })}`);
    report(`create at an index: ${await placed({ index: 0 })}`);
    const highlighted = await describe(browser.tabs.update(current.id, { highlighted: true, active: false }));
    report(`highlight not active: ${typeof highlighted === "string" ? highlighted : "done"}`);
    report(`query bad status: ${await describe(browser.tabs.query({ status: "done" }))}`);
    report(`TAB_ID_NONE: ${browser.tabs.TAB_ID_NONE}`);
    parent.postMessage(lines, "*");
});
