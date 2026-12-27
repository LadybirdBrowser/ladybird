// Asks the browser to move tabs and to open, change and close windows, while the page that embeds this one hands it each
// request that the browser makes of the UI. This page then does what a UI would: it reports the windows that changed,
// and then answers the request.
const waiters = { request: [], reported: [], answered: [] };
addEventListener("message", event => {
    for (const type of ["request", "reported", "answered"]) {
        if (!(type in event.data)) continue;
        const waiter = waiters[type].shift();
        waiter(event.data[type]);
    }
});
const next = type => new Promise(resolve => waiters[type].push(resolve));
const sendReport = report => {
    parent.postMessage({ report }, "*");
    return next("reported");
};
const answer = answer => {
    parent.postMessage({ answer }, "*");
    return next("answered");
};

(async () => {
    const lines = [];
    const report = line => lines.push(line);
    const describe = async promise => {
        try {
            return await promise;
        } catch (error) {
            return `error: ${error.message}`;
        }
    };

    // The windows of this UI, by their keys, and the names that the output gives tabs and windows, as their IDs vary.
    const windows = new Map();
    const tabNames = new Map();
    const windowNames = new Map();
    const tabName = id => tabNames.get(id) ?? `${id}`;
    const windowName = id => windowNames.get(id) ?? `${id}`;
    const reportWindow = async (key, extra = {}) => {
        const window = windows.get(key);
        const reported = await sendReport({ window: key, ...window, ...extra });
        return reported;
    };
    const openWindow = async (tabs, extra = {}) => {
        const reported = await sendReport({ window: null, tabs, current: 0, ...extra });
        windows.set(reported.window, { tabs: reported.tabs, current: 0, ...extra });
        return reported;
    };

    const tab = await browser.tabs.getCurrent();
    report(`move with empty URL list: ${await describe(browser.windows.create({ tabId: tab.id, url: [] }))}`);
    report(
        `move with store: ${await describe(browser.windows.create({ tabId: tab.id, cookieStoreId: "firefox-default" }))}`
    );
    tabNames.set(tab.id, "this");
    const first = await openWindow(["this", "new", "new"]);
    const [, a, b] = first.tabs;
    tabNames.set(a, "A").set(b, "B");
    windowNames.set(first.window, "W1");
    const second = await openWindow(["new"]);
    const c = second.tabs[0];
    tabNames.set(c, "C");
    windowNames.set(second.window, "W2");
    const firstId = (await browser.tabs.get(a)).windowId;
    const secondId = (await browser.tabs.get(c)).windowId;

    // Each call hands the UI one request, which `handle` does before it is answered.
    const play = async (call, handle, afterAnswer) => {
        const settled = describe(call);
        parent.postMessage({ request: true }, "*");
        const request = await next("request");
        const fields = [`${request.kind}`];
        if (request.moves.length)
            fields.push(
                request.moves.map(move => `${tabName(move.tab)} to ${windowName(move.window)}:${move.index}`).join(", ")
            );
        if (request.tab !== undefined) fields.push(`tab ${tabName(request.tab)}`);
        if (request.kind === "update" || request.kind === "close") fields.push(`window ${windowName(request.window)}`);
        if (request.kind === "pin") fields.push(`pinned ${request.pinned}`);
        if (request.urls.length) fields.push(`urls ${request.urls}`.replaceAll(location.origin, "<base>"));
        for (const key of ["state", "left", "top", "width", "height"])
            if (request[key] !== undefined) fields.push(`${key} ${request[key]}`);
        if (request.titlePreface !== undefined) fields.push(`prefix ${JSON.stringify(request.titlePreface)}`);
        if (request.popup) fields.push("popup");
        if (request.allowScriptsToClose) fields.push("script-closable");
        if (request.drawAttention) fields.push("drawAttention");
        report(`request: ${fields.join(", ")}`);
        const result = (await handle(request)) ?? {};
        await answer({ id: request.id, ...result });
        await afterAnswer?.();
        return await settled;
    };
    const describeTabs = tabs =>
        Array.isArray(tabs)
            ? tabs.map(each => `${tabName(each.id)} in ${windowName(each.windowId)}:${each.index}`).join(", ")
            : tabs;

    // NB: The extension names the windows by their IDs, and the UI by their keys.
    windowNames.set(firstId, "W1").set(secondId, "W2");

    // Moves within a window and to another window, which the UI makes and reports.
    const doMoves = async request => {
        const changed = new Set();
        for (const move of request.moves) {
            for (const [key, window] of windows) {
                if (window.tabs.includes(move.tab)) {
                    window.tabs.splice(window.tabs.indexOf(move.tab), 1);
                    window.current = Math.min(window.current, window.tabs.length - 1);
                    changed.add(key);
                }
            }
            windows.get(move.window).tabs.splice(move.index, 0, move.tab);
            changed.add(move.window);
        }
        for (const key of changed) await reportWindow(key, { moved: request.moves[0].tab });
    };
    // A tab named twice moves twice and both results show its final position.
    const idsToMove = [a, b, a];
    idsToMove.toJSON = () => [b, a, b];
    const repeated = await play(browser.tabs.move(idsToMove, { index: 1 }), doMoves);
    report(`move again: ${describeTabs(repeated)}`);
    report(`move within: ${describeTabs(await play(browser.tabs.move(b, { index: 0 }), doMoves))}`);
    report(
        `move to another window: ${describeTabs(await play(browser.tabs.move([a], { windowId: secondId, index: -1 }), doMoves))}`
    );

    // A tab is highlighted as the tab that its window shows.
    const activate = async request => {
        const window = windows.get(second.window);
        window.current = window.tabs.indexOf(request.tab);
        await reportWindow(second.window);
    };
    const indices = [1];
    let converted = false;
    indices.toJSON = () => {
        converted = true;
        return [1];
    };
    const highlighted = await play(browser.tabs.highlight({ windowId: secondId, tabs: indices }), activate);
    report(`highlight called toJSON: ${converted}`);
    report(`highlight: active ${highlighted.tabs?.filter(each => each.active).map(each => tabName(each.id))}`);
    // NB: A UI that answers without a report of the change still settles the call, with the window as it is.
    const unchanged = await play(browser.tabs.highlight({ windowId: secondId, tabs: 0 }), () => {});
    report(`highlight without a report: settled with window ${windowName(unchanged.id)}`);
    report(
        `highlight without a report: active ${unchanged.tabs?.filter(each => each.active).map(each => tabName(each.id))}`
    );
    const brief = await browser.tabs.highlight({ windowId: secondId, tabs: 1, populate: false });
    report(`highlight with populate false: tabs ${"tabs" in brief}`);
    report(`highlight of two tabs: ${await describe(browser.tabs.highlight({ windowId: secondId, tabs: [0, 1] }))}`);

    // The UI pins a tab, or refuses to.
    const pinned = await play(browser.tabs.update(b, { pinned: true }), () => {});
    report(`pin: pinned ${pinned.pinned}`);
    // A move to the boundary after the last pinned tab still counts. The pinned tab stays on its side.
    const boundary = await play(browser.tabs.move([tab.id, b], { index: 1 }), doMoves);
    report(`move to pinned boundary: ${describeTabs(boundary)}`);
    report(`pin refused: ${await play(browser.tabs.update(c, { pinned: true }), () => ({ error: "No pin" }))}`);

    // A window opens with a tab that moves to it, or with a new tab.
    const created = await play(browser.windows.create({ tabId: b }), async request => {
        const window = windows.get(first.window);
        window.tabs.splice(window.tabs.indexOf(request.tab), 1);
        await reportWindow(first.window);
        const opened = await openWindow([request.tab]);
        windowNames.set(opened.window, "W3");
        return { window: opened.window };
    });
    windowNames.set(created.id, "W3");
    report(
        `create with a tab: ${windowName(created.id)}, tabs ${describeTabs(created.tabs)}, focused ${created.focused}`
    );
    // A window can open several URLs at once. Check what the UI would receive.
    await play(
        browser.windows.create({ url: ["one.html", "../two.html", "/three.html"], allowScriptsToClose: true }),
        () => ({
            error: "Skip opening the window",
        })
    );
    for (const url of ["owned.html", ["owned.html"], "https://a.example/"]) {
        await play(browser.windows.create({ url }), () => ({ error: "Skip opening the window" }));
    }
    const popup = await play(
        browser.windows.create({ url: "https://a.example/", type: "panel", width: 50, top: 20, titlePreface: "[1] " }),
        async () => {
            const opened = await openWindow(["new"], { popup: true });
            tabNames.set(opened.tabs[0], "D");
            windowNames.set(opened.window, "W4");
            return { window: opened.window };
        }
    );
    report(`create a popup: type ${popup.type}, tabs ${popup.tabs.length}`);
    report(
        `move and make closable: ${await describe(browser.windows.create({ tabId: b, allowScriptsToClose: true }))}`
    );
    report(`create in private: ${await describe(browser.windows.create({ incognito: true }))}`);
    report(`create too far: ${await describe(browser.windows.create({ left: 1 << 22 }))}`);
    report(`negative width: ${await describe(browser.windows.create({ width: -1 }))}`);
    report(`negative height: ${await describe(browser.windows.update(secondId, { height: -10 }))}`);

    // A window changes and closes.
    const updated = await play(
        browser.windows.update(secondId, { state: "maximized", drawAttention: true, titlePreface: "[2] " }),
        async () => {
            windows.get(second.window).state = "maximized";
            await reportWindow(second.window);
        }
    );
    report(`update: state ${updated.state}`);
    await play(browser.windows.update(secondId, { titlePreface: "" }), () => {});
    report(`update with nothing to do: ${windowName((await browser.windows.update(secondId, { focused: false })).id)}`);
    const popupKey = [...windows.keys()].find(key => windows.get(key).popup);
    // Qt reports the closing window and answers the request before its tabs finish closing.
    // windows.remove() should wait for the removal that other callers can observe.
    const order = [];
    browser.windows.onRemoved.addListener(id => {
        if (id === popup.id) order.push("event");
    });
    const removing = browser.windows.remove(popup.id).then(result => {
        order.push("resolved");
        return result;
    });
    const removed = await play(
        removing,
        () => reportWindow(popupKey, { closing: true }),
        async () => {
            report(`removed window is closing: ${(await browser.tabs.get(popup.tabs[0].id)).windowId === popup.id}`);
            const popupWindow = windows.get(popupKey);
            report(
                `new tab in a closing window: ${await reportWindow(popupKey, { tabs: [...popupWindow.tabs, "new"] })}`
            );
            report(`waiting for the last tab: ${order.length === 0}`);
            await browser.tabs.remove(popup.tabs[0].id);
        }
    );
    report(`remove: ${removed}, ${order.join(", ")}`);
    report(
        `removed window gone: ${await browser.windows.get(popup.id).then(
            () => false,
            () => true
        )}`
    );

    // Approve more removals than one page can wait for, but keep the last tab in the model.
    // No removal can succeed until we report that the tab has actually closed.
    const last = await openWindow(["new"]);
    const lastId = (await browser.tabs.get(last.tabs[0])).windowId;
    const calls = Array.from({ length: 64 }, () => describe(browser.windows.remove(lastId)));
    const requests = [];
    for (const _ of calls) {
        parent.postMessage({ request: true }, "*");
        requests.push(await next("request"));
    }
    // The requests already count towards the limit while the UI is deciding.
    report(`window at limit: ${await describe(browser.windows.remove(lastId))}`);
    report(`tab at limit: ${await describe(browser.tabs.remove(last.tabs[0]))}`);
    await reportWindow(last.window, { closing: true });
    for (const { id } of requests) await answer({ id });
    await reportWindow(first.window, { close: last.tabs });
    report(`settled after removal: ${(await Promise.all(calls)).filter(result => result === undefined).length}`);
    windows.delete(last.window);

    // NB: The tabs and windows of this test go away, and the tab of this page goes back to a window of its own.
    await browser.tabs.remove([a, b, c]);
    for (const key of windows.keys()) {
        if (key !== popupKey) await reportWindow(key, { tabs: [], current: undefined, closing: true });
    }
    parent.postMessage(lines, "*");
})();
