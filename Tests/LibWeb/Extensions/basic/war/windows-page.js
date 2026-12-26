// Reports what the extension sees of tabs and windows while the page that embeds this one sends the browser reports of
// windows, as a UI would. Each report names the window by the key that the browser gave it, and its tabs: "this" is the
// tab of the embedding page, and "new" a new tab.
const events = [];
const waiters = [];
const record = (name, details) => {
    events.push({ name, details });
    for (const waiter of [...waiters]) {
        if (waiter.predicate(name, details)) {
            waiters.splice(waiters.indexOf(waiter), 1);
            waiter.resolve(details);
        }
    }
};
// Waits for an event that the predicate matches, of those that came after the event at `after` in the list.
const waitFor = (predicate, after = 0) =>
    new Promise(resolve => {
        const event = events.slice(after).find(each => predicate(each.name, each.details));
        if (event) resolve(event.details);
        else waiters.push({ predicate, resolve });
    });
browser.tabs.onCreated.addListener(tab => record("tabs.onCreated", { tabId: tab.id, tab }));
browser.tabs.onRemoved.addListener((tabId, info) => record("tabs.onRemoved", { tabId, ...info }));
browser.tabs.onActivated.addListener(info => record("tabs.onActivated", info));
browser.tabs.onHighlighted.addListener(info => record("tabs.onHighlighted", info));
browser.tabs.onMoved.addListener((tabId, info) => record("tabs.onMoved", { tabId, ...info }));
browser.tabs.onDetached.addListener((tabId, info) => record("tabs.onDetached", { tabId, ...info }));
browser.tabs.onAttached.addListener((tabId, info) => record("tabs.onAttached", { tabId, ...info }));
browser.windows.onCreated.addListener(window => record("windows.onCreated", { windowId: window.id }));
browser.windows.onRemoved.addListener(windowId => record("windows.onRemoved", { windowId }));
browser.windows.onFocusChanged.addListener(windowId => record("windows.onFocusChanged", { windowId }));
const boundsChanges = [];
browser.windows.onBoundsChanged.addListener(window => (window.width = 0));
const onBoundsChanged = window => boundsChanges.push(window);
chrome.windows.onBoundsChanged.addListener(onBoundsChanged);

const sendReport = report =>
    new Promise(resolve => {
        addEventListener("message", event => resolve(event.data), { once: true });
        parent.postMessage(report, "*");
    });

const is = (name, tabId) => (eventName, details) => eventName === name && details.tabId === tabId;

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
    // NB: Other tests open tabs and windows at the same time, so the IDs vary, and only the events of this test count.
    const own = { tabs: new Set(), windows: new Set() };

    // A window with the tab of this page moves the tab out of the window of its own that it had.
    const tab = await browser.tabs.getCurrent();
    own.tabs.add(tab.id);
    const first = await sendReport({ window: null, tabs: ["this"], current: 0 });
    const attached = await waitFor(is("tabs.onAttached", tab.id));
    const firstWindow = attached.newWindowId;
    own.windows.add(firstWindow);
    const detached = await waitFor(is("tabs.onDetached", tab.id));
    await waitFor((name, details) => name === "windows.onRemoved" && details.windowId === detached.oldWindowId);
    await waitFor((name, details) => name === "windows.onCreated" && details.windowId === firstWindow);
    report(`moved into a window: from position ${detached.oldPosition}, to position ${attached.newPosition}`);

    const resized = { window: first.window, tabs: ["this"], current: 0, width: 650, height: 410 };
    await sendReport(resized);
    await sendReport(resized);
    const moved = { ...resized, left: -20, top: 50 };
    await sendReport(moved);
    const currentWindow = await browser.windows.get(firstWindow);
    chrome.windows.onBoundsChanged.removeListener(onBoundsChanged);
    const changes = boundsChanges.filter(window => window.id === firstWindow);
    const bounds = window => [window.left, window.top, window.width, window.height].join(",");
    report(`bounds changes: ${changes.map(bounds).join(" then ")}`);
    report(`last bounds match: ${changes.length > 0 && bounds(changes.at(-1)) === bounds(currentWindow)}`);
    report(`tabs in a bounds change: ${typeof changes[0]?.tabs}`);

    const filter = { windowTypes: ["normal", "unknown"] };
    report(`getAll with a bad window type: ${await describe(browser.windows.getAll(filter))}`);
    report(`get with a bad window type: ${await describe(browser.windows.get(firstWindow, filter))}`);

    // A new foreground tab is created, and then activated.
    const beforeSwitch = Date.now();
    const withNew = await sendReport({ window: first.window, tabs: ["this", "new"], current: 1 });
    const foreground = withNew.tabs[1];
    own.tabs.add(foreground);
    const created = await waitFor(is("tabs.onCreated", foreground));
    const activated = await waitFor(is("tabs.onActivated", foreground));
    const highlighted = await waitFor(
        (name, details) => name === "tabs.onHighlighted" && details.tabIds.includes(foreground)
    );
    report(
        `new foreground tab: in the window ${created.tab.windowId === firstWindow}, index ${created.tab.index}, active ${created.tab.active}`
    );
    report(
        `activated: in the window ${activated.windowId === firstWindow}, previous tab ${activated.previousTabId === tab.id}, after onCreated ${events.findIndex(each => each.name === "tabs.onActivated" && each.details.tabId === foreground) > events.findIndex(each => each.name === "tabs.onCreated" && each.details.tabId === foreground)}`
    );
    report(`highlighted: ${highlighted.tabIds.length} tab, in the window ${highlighted.windowId === firstWindow}`);
    const queried = await browser.tabs.query({ windowId: firstWindow });
    report(`query of the window: ${queried.map(each => (each.id === tab.id ? "this" : "new"))}`);
    report(
        `this tab: index ${(await browser.tabs.get(tab.id)).index}, active ${(await browser.tabs.get(tab.id)).active}`
    );

    const lastAccessed = queried[0].lastAccessed;
    report(`last access at switch: ${lastAccessed >= beforeSwitch && lastAccessed <= queried[1].lastAccessed}`);

    // Reading the filter removes the last listener. The new one should still hear the updates.
    const temporary = () => {};
    browser.tabs.onUpdated.addListener(temporary);
    browser.tabs.onUpdated.addListener((tabId, changeInfo) => record("tabs.onUpdated", { tabId, changeInfo }), {
        get tabId() {
            browser.tabs.onUpdated.removeListener(temporary);
            return foreground;
        },
    });

    // A change of opener is reported once. TAB_ID_NONE removes it without closing either tab.
    const setOpener = openerTabId => browser.tabs.update(foreground, { openerTabId });
    const withOpener = await setOpener(tab.id);
    await setOpener(tab.id);
    const cleared = await setOpener(browser.tabs.TAB_ID_NONE);
    report(`set opener: ${withOpener.openerTabId === tab.id}, cleared: ${!("openerTabId" in cleared)}`);
    await setOpener(tab.id);

    const setSuccessor = successorTabId => browser.tabs.update(foreground, { successorTabId });
    const withSuccessor = await setSuccessor(tab.id);
    const self = await setSuccessor(foreground);
    report(`set successor: ${withSuccessor.successorTabId === tab.id}, self: ${self.successorTabId}`);
    await setSuccessor(tab.id);
    report(`clear successor: ${(await setSuccessor(browser.tabs.TAB_ID_NONE)).successorTabId}`);
    await setSuccessor(tab.id);

    // A reorder tells of the tab that moved, which the report names. Without the name, the order alone tells only that
    // a tab moved.
    const moves = [
        [[foreground, tab.id], foreground],
        [[tab.id, foreground], foreground],
        [[foreground, tab.id], tab.id],
        [[tab.id, foreground], tab.id],
        [[foreground, tab.id], undefined],
        [[tab.id, foreground], undefined],
    ];
    for (const [order, moved] of moves) {
        const after = events.length;
        await sendReport({ window: first.window, tabs: order, current: order.indexOf(foreground), moved });
        const event = await waitFor((name, details) => name === "tabs.onMoved" && own.tabs.has(details.tabId), after);
        report(
            `reorder to [${order.map(id => (id === tab.id ? "this" : "new"))}]${moved === undefined ? " without the name" : ""}: ${event.tabId === tab.id ? "this" : "new"} moved from ${event.fromIndex} to ${event.toIndex}, in the window ${event.windowId === firstWindow}`
        );
    }

    const reordered = await browser.tabs.get(tab.id);
    report(`last access unchanged after reordering: ${reordered.lastAccessed === lastAccessed}`);

    report(`opener after reordering: ${(await browser.tabs.get(foreground)).openerTabId === tab.id}`);
    report(`successor after reordering: ${(await browser.tabs.get(foreground)).successorTabId === tab.id}`);
    const openerChanges = (start = 0) =>
        events
            .slice(start)
            .filter(
                ({ name, details }) =>
                    is("tabs.onUpdated", foreground)(name, details) && "openerTabId" in details.changeInfo
            )
            .map(({ details }) =>
                details.changeInfo.openerTabId === tab.id ? "this" : details.changeInfo.openerTabId
            );
    report(`opener updates: ${openerChanges().join(", ")}`);

    // A tab that moves into another window, where it is current, is detached, attached, and then activated there.
    const second = await sendReport({ window: null, tabs: ["new"], current: 0 });
    const other = second.tabs[0];
    own.tabs.add(other);
    const secondWindow = (await waitFor(is("tabs.onCreated", other))).tab.windowId;
    own.windows.add(secondWindow);
    const action = browser.browserAction;
    await action.setTitle({ windowId: firstWindow, title: "First" });
    await action.setTitle({ windowId: secondWindow, title: "Second" });
    await action.setBadgeText({ tabId: foreground, text: "Tab" });
    report(`action before move: ${await action.getTitle({ tabId: foreground })}`);
    let after;
    const beforeMove = events.length;
    await sendReport({ window: second.window, tabs: [other, foreground], current: 1 });
    await sendReport({ window: first.window, tabs: [tab.id], current: 0 });
    const movedOut = await waitFor(is("tabs.onDetached", foreground), beforeMove);
    const movedIn = await waitFor(is("tabs.onAttached", foreground), beforeMove);
    const activatedThere = await waitFor(is("tabs.onActivated", foreground), beforeMove);
    const activatedHere = await waitFor(is("tabs.onActivated", tab.id), beforeMove);
    report(
        `detached: from the first window ${movedOut.oldWindowId === firstWindow}, position ${movedOut.oldPosition}; attached: to the second window ${movedIn.newWindowId === secondWindow}, position ${movedIn.newPosition}`
    );
    report(
        `action after move: ${await action.getTitle({ tabId: foreground })}, badge ${await action.getBadgeText({ tabId: foreground })}`
    );
    report(`action left behind: ${await action.getTitle({ tabId: tab.id })}`);
    const order = name =>
        events.findIndex(
            (each, index) => index >= beforeMove && each.name === name && each.details.tabId === foreground
        );
    report(
        `activated in the second window ${activatedThere.windowId === secondWindow}, previous tab ${activatedThere.previousTabId === other}, after onAttached ${order("tabs.onActivated") > order("tabs.onAttached")}`
    );
    report(
        `this tab activated in the first window ${activatedHere.windowId === firstWindow}, previous tab ${activatedHere.previousTabId === foreground}`
    );
    const beforeQuery = Date.now();
    const reactivated = await browser.tabs.get(tab.id);
    report(
        `active tab accessed now: ${reactivated.lastAccessed >= beforeQuery && reactivated.lastAccessed <= Date.now()}`
    );
    const movedTab = await browser.tabs.get(foreground);
    report(`opener after detaching: ${movedTab.openerTabId}`);
    report(`opener updates on detach: ${openerChanges(beforeMove).join(", ")}`);
    report(`opener in another window: ${await describe(setOpener(tab.id))}`);
    report(`successor after detaching: ${movedTab.successorTabId}`);
    report(`successor in another window: ${await describe(setSuccessor(tab.id))}`);
    report(`unknown successor: ${await describe(setSuccessor(999999999))}`);
    report(
        `moved tab: in the second window ${movedTab.windowId === secondWindow}, index ${movedTab.index}, active ${movedTab.active}`
    );

    // An extension page in a tab sees the window that the tab is in, also after the tab moved to another window.
    const search = `?${crypto.randomUUID()}`;
    const ready = new Promise(resolve => (new BroadcastChannel(search).onmessage = resolve));
    const pageTab = await browser.tabs.create({
        url: browser.runtime.getURL(`war/views-tab.html${search}`),
        active: false,
    });
    own.tabs.add(pageTab.id);
    await ready;
    const viewsOf = windowId =>
        browser.extension.getViews({ windowId }).filter(view => view.location.search === search).length;
    report(
        `views of the window of the new tab: ${viewsOf(pageTab.windowId)}, of the second window ${viewsOf(secondWindow)}`
    );
    after = events.length;
    await sendReport({ window: second.window, tabs: [other, foreground, pageTab.id], current: 1 });
    await waitFor(is("tabs.onAttached", pageTab.id), after);
    report(
        `views after the move: of its window before ${viewsOf(pageTab.windowId)}, of the second window ${viewsOf(secondWindow)}`
    );
    const contexts = await browser.runtime.getContexts({ windowIds: [secondWindow] });
    report(`contexts of the second window: ${contexts.filter(context => context.documentUrl.endsWith(search)).length}`);

    // The focus goes to the second window, leaves to one that the extension does not see, and comes back.
    // NB: The focus is the browser's, which other tests move too, so only its events in reply to this test count.
    const focusedHere = (name, details) => name === "windows.onFocusChanged" && details.windowId === secondWindow;
    after = events.length;
    await sendReport({ window: second.window, tabs: [other, foreground, pageTab.id], current: 1, focused: true });
    await waitFor(focusedHere, after);
    report("focused: onFocusChanged seen");
    after = events.length;
    await sendReport({ window: second.window, tabs: [other, foreground, pageTab.id], current: 1, focused: false });
    await waitFor((name, details) => name === "windows.onFocusChanged" && details.windowId !== secondWindow, after);
    report(`focus left: focused ${(await browser.windows.get(secondWindow)).focused}`);
    after = events.length;
    await sendReport({ window: second.window, tabs: [other, foreground, pageTab.id], current: 1, focused: true });
    await waitFor(focusedHere, after);
    report("focus came back: onFocusChanged seen");
    await sendReport({ window: second.window, tabs: [other, foreground, pageTab.id], current: 1, focused: false });

    // A tab tells the window that it was in as it closes, whether the window closed before the tab or after it.
    after = events.length;
    await sendReport({ window: second.window, tabs: [other, foreground, pageTab.id], current: 1, closing: true });
    await browser.tabs.remove([other, foreground, pageTab.id]);
    const removedFirst = await waitFor(is("tabs.onRemoved", other), after);
    await waitFor(is("tabs.onRemoved", foreground), after);
    await waitFor((name, details) => name === "windows.onRemoved" && details.windowId === secondWindow, after);
    const closedTitle = await describe(action.getTitle({ windowId: secondWindow }));
    report(`action in closed window: ${String(closedTitle).replace(secondWindow, "ID")}`);
    report(
        `window closed first: removed from its window ${removedFirst.windowId === secondWindow}, window closing ${removedFirst.isWindowClosing}`
    );
    const third = await sendReport({ window: null, tabs: ["new", "new", "new"], current: 0 });
    third.tabs.forEach(id => own.tabs.add(id));
    const thirdWindow = (await waitFor(is("tabs.onCreated", third.tabs[1]))).tab.windowId;
    own.windows.add(thirdWindow);

    // Closing a tab connects its predecessors to its successor, dropping any resulting self-link.
    const [a, b, c] = third.tabs;
    await browser.tabs.update(a, { successorTabId: b });
    await browser.tabs.update(b, { successorTabId: c });
    await browser.tabs.update(c, { successorTabId: b });
    await browser.tabs.remove(b);
    await waitFor(is("tabs.onRemoved", b));
    const remaining = await browser.tabs.query({ windowId: thirdWindow });
    report(`successors after close: ${remaining[0].successorTabId === c}, ${remaining[1].successorTabId}`);
    after = events.length;
    await browser.tabs.remove([a, c]);
    const removedLast = await waitFor(is("tabs.onRemoved", c), after);
    await waitFor((name, details) => name === "windows.onRemoved" && details.windowId === thirdWindow, after);
    await sendReport({ window: third.window, tabs: [a, c], current: 0, closing: true });
    report(
        `tabs closed first: removed from its window ${removedLast.windowId === thirdWindow}, window closing ${removedLast.isWindowClosing}`
    );
    report(
        `closed window: ${(await describe(browser.windows.get(thirdWindow))).toString().replace(thirdWindow, "ID")}`
    );

    // A tab that left its window, and is in no other yet, is where the extension last heard it was.
    const withLeaving = await sendReport({ window: first.window, tabs: ["this", "new"], current: 0 });
    const leaving = withLeaving.tabs[1];
    own.tabs.add(leaving);
    await waitFor(is("tabs.onCreated", leaving));
    await sendReport({ window: first.window, tabs: ["this"], current: 0 });
    const waiting = await browser.tabs.get(leaving);
    const inQuery = (await browser.tabs.query({ windowId: firstWindow })).some(each => each.id === leaving);
    report(
        `leaving tab: in the first window ${waiting.windowId === firstWindow}, index ${waiting.index}, in its query ${inQuery}`
    );
    after = events.length;
    const fourth = await sendReport({ window: null, tabs: [leaving], current: 0 });
    const leftFrom = await waitFor(is("tabs.onDetached", leaving), after);
    report(`left from the first window ${leftFrom.oldWindowId === firstWindow}, position ${leftFrom.oldPosition}`);
    await sendReport({ window: fourth.window, tabs: [leaving], current: 0, closing: true });
    await browser.tabs.remove(leaving);

    // A window whose last tab closes takes the focus with it before another window gains it.
    const fifth = await sendReport({ window: null, tabs: ["new"], current: 0, focused: true });
    const sixth = await sendReport({ window: null, tabs: ["new"], current: 0 });
    const [closingTab, staying] = [fifth.tabs[0], sixth.tabs[0]];
    own.tabs.add(closingTab).add(staying);
    const fifthWindow = (await waitFor(is("tabs.onCreated", closingTab))).tab.windowId;
    const sixthWindow = (await waitFor(is("tabs.onCreated", staying))).tab.windowId;
    after = events.length;
    await sendReport({ window: sixth.window, tabs: [staying], current: 0, focused: true, close: [closingTab] });
    await waitFor((name, details) => name === "windows.onFocusChanged" && details.windowId === sixthWindow, after);
    await waitFor((name, details) => name === "windows.onRemoved" && details.windowId === fifthWindow, after);
    const position = predicate =>
        events.findIndex((each, index) => index >= after && predicate(each.name, each.details));
    const focusedPosition = position(
        (name, details) => name === "windows.onFocusChanged" && details.windowId === sixthWindow
    );
    report(
        `focus moved after the close: tab removed first ${position(is("tabs.onRemoved", closingTab)) < focusedPosition}, window removed first ${position((name, details) => name === "windows.onRemoved" && details.windowId === fifthWindow) < focusedPosition}`
    );
    await sendReport({ window: fifth.window, tabs: [], closing: true });

    // A background page acts from the window that had the focus last, whose views it sees as its current window's.
    const viewsSearch = `?${crypto.randomUUID()}`;
    const viewsReady = new Promise(resolve => (new BroadcastChannel(viewsSearch).onmessage = resolve));
    const viewsTab = await browser.tabs.create({
        url: browser.runtime.getURL(`war/views-tab.html${viewsSearch}`),
        active: false,
    });
    own.tabs.add(viewsTab.id);
    await viewsReady;
    await sendReport({ window: sixth.window, tabs: [staying, viewsTab.id], current: 0, focused: true });
    const background = await browser.runtime.getBackgroundPage();
    // NB: Other tests move the focus too, so this counts only when the window that the background page acts from stayed
    //     the same all along.
    let sameViews = false;
    for (let attempt = 0; attempt < 100 && !sameViews; ++attempt) {
        const before = (await background.browser.windows.getCurrent()).id;
        const current = background.browser.extension.getViews({ windowId: browser.windows.WINDOW_ID_CURRENT });
        const ofWindow = background.browser.extension.getViews({ windowId: before });
        const stayed = (await background.browser.windows.getCurrent()).id === before;
        sameViews = stayed && current.length === ofWindow.length && current.every(view => ofWindow.includes(view));
    }
    report(`views of the current window of the background page are those of its windows.getCurrent(): ${sameViews}`);
    report(
        `background page in the views of a window: ${browser.extension.getViews({ windowId: sixthWindow }).includes(background)}`
    );
    after = events.length;
    await sendReport({ window: sixth.window, tabs: [staying, viewsTab.id], current: 0, closing: true });
    await browser.tabs.remove([staying, viewsTab.id]);
    await waitFor((name, details) => name === "windows.onRemoved" && details.windowId === sixthWindow, after);

    // A window that opens is not the one that had the focus last.
    const unfocused = await browser.tabs.create({ active: false });
    own.tabs.add(unfocused.id);
    report(
        `a new window is the last focused one: ${(await browser.windows.getLastFocused()).id === unfocused.windowId}`
    );
    await browser.tabs.remove(unfocused.id);

    // NB: The tab of this page goes back to a window of its own, so that the tests after this one see it as before.
    after = events.length;
    await sendReport({ window: first.window, tabs: [], closing: true });
    await waitFor((name, details) => name === "windows.onRemoved" && details.windowId === firstWindow, after);
    report(`back in a window of its own: ${(await browser.tabs.get(tab.id)).windowId !== firstWindow}`);
    const ownEvents = events.filter(each => own.tabs.has(each.details.tabId) || own.windows.has(each.details.windowId));
    report(`onMoved events: ${ownEvents.filter(each => each.name === "tabs.onMoved").length}`);
    report(
        `onCreated of this tab: ${ownEvents.filter(each => each.name === "tabs.onCreated" && each.details.tabId === tab.id).length}`
    );
    parent.postMessage(lines, "*");
})();
