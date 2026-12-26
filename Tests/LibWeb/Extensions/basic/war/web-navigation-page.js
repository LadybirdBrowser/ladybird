// Makes a frame for the URL that the fragment names, and reports the events of its navigations, and what getFrame() and
// getAllFrames() find of it. Once the frame has loaded, it moves to a fragment and uses the History API when told to,
// then goes to the second page that the fragment of that URL names, and back.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    const url = new URL(location.hash.substring(1));
    const [second, rewritten] = url.hash.substring(1).split("|");
    url.hash = "";
    const path = text => {
        const parsed = new URL(text);
        return parsed.host === url.host ? `${parsed.pathname.split("/").pop()}${parsed.hash}` : "another URL";
    };
    const filter = { url: [{ hostEquals: url.hostname, schemes: ["http"] }] };

    report(`listeners before: ${browser.webNavigation.onCommitted.hasListeners()}`);
    const events = [];
    const waiters = [];
    const count = name => events.filter(event => event.name === name).length;
    const until = async predicate => {
        while (!predicate()) await new Promise(resolve => waiters.push(resolve));
    };
    let javascriptURLs = 0;
    browser.webNavigation.onBeforeNavigate.addListener(details => {
        if (details.url.startsWith("javascript:")) ++javascriptURLs;
    });
    const names = [
        "onBeforeNavigate",
        "onCommitted",
        "onDOMContentLoaded",
        "onCompleted",
        "onReferenceFragmentUpdated",
        "onHistoryStateUpdated",
        "onErrorOccurred",
        "onCreatedNavigationTarget",
    ];
    for (const name of names) {
        browser.webNavigation[name].addListener(details => {
            events.push({ name, details });
            for (const waiter of waiters.splice(0)) waiter();
        }, filter);
    }
    // NB: The events of about:blank documents, which the filter above leaves out.
    const blankEvents = [];
    for (const name of names) {
        browser.webNavigation[name].addListener(details => {
            if (details.url !== "about:blank") return;
            blankEvents.push({ name, details });
            for (const waiter of waiters.splice(0)) waiter();
        });
    }
    // NB: The update of the URL of an initial about:blank document before its load is told of. Other copies of this test
    //     may run at the same time, so the fragment is one of this copy's own.
    const earlyURL = `about:blank#early-${crypto.randomUUID()}`;
    const earlyUpdates = [];
    for (const name of names) {
        browser.webNavigation[name].addListener(details => {
            if (details.url !== earlyURL) return;
            earlyUpdates.push({ name, details });
            for (const waiter of waiters.splice(0)) waiter();
        });
    }
    // NB: The events of documents with the URL of this page, as document.open() gives a frame of it.
    const ownURLEvents = [];
    for (const name of names) {
        browser.webNavigation[name].addListener(details => {
            if (details.url === location.href && details.frameId !== 0) ownURLEvents.push({ name, details });
        });
    }
    let unmatched = 0;
    browser.webNavigation.onCommitted.addListener(() => ++unmatched, {
        url: [{ hostEquals: "other.webnavigation.localhost" }],
    });
    report(`listeners after: ${browser.webNavigation.onCommitted.hasListeners()}`);

    // A listener that the Hub refuses is not added, and can be added again with a filter that is valid.
    const refused = () => {};
    browser.webNavigation.onCompleted.addListener(refused, { url: [{ ports: [65536] }] });
    await browser.webNavigation.getAllFrames({ tabId: 1 }).catch(() => {});
    const refusedListenerKept = browser.webNavigation.onCompleted.hasListener(refused);
    browser.webNavigation.onCompleted.addListener(refused, { url: [{ hostEquals: "other.webnavigation.localhost" }] });
    report(
        `refused listener: kept ${refusedListenerKept}, added again ${browser.webNavigation.onCompleted.hasListener(refused)}`
    );

    const navigated = new Promise(resolve =>
        addEventListener("message", event => {
            if (event.data === "navigated") resolve();
        })
    );
    // NB: The listeners are added once the Hub answers a call that the page makes after them.
    await browser.webNavigation.getAllFrames({ tabId: 1 }).catch(() => {});
    const frame = document.createElement("iframe");
    frame.src = url.href;
    document.body.appendChild(frame);
    await until(() => count("onCompleted") === 1);
    frame.contentWindow.postMessage("navigate", "*");
    await navigated;
    await until(() => count("onHistoryStateUpdated") === 3);

    // NB: getFrame() and getAllFrames() look at the frame before it leaves.
    const found = await browser.webNavigation.getFrame({
        tabId: events[0].details.tabId,
        frameId: events[0].details.frameId,
    });
    const all = await browser.webNavigation.getAllFrames({ tabId: events[0].details.tabId });
    const parentDocument = all.find(frame => frame.frameId === found.parentFrameId);
    const { sender } = await browser.runtime.sendMessage({ kind: "echo" });
    const firstLoad = events.slice();
    const { documentId, frameId, tabId } = found;
    const getFrame = options =>
        browser.webNavigation.getFrame({ documentId, ...options }).catch(error => error.message);
    const byDocument = await getFrame();
    const byBoth = await getFrame({ tabId, frameId });
    const wrongTab = await getFrame({ tabId: 1e9 });
    const wrongFrame = await getFrame({ frameId: 0 });

    frame.contentWindow.postMessage(second, "*");
    await until(() => count("onCompleted") === 2);
    const afterNavigation = await getFrame();
    frame.contentWindow.postMessage("back", "*");
    await until(() => count("onCommitted") === 3);
    // NB: The events of the load of the document that the frame comes back to come at no set time after it commits.
    events.length = events.findLastIndex(event => event.name === "onCommitted") + 1;

    const first = events[0].details;
    for (const { name, details } of events) {
        const transition = details.transitionType
            ? `, ${details.transitionType} [${details.transitionQualifiers}]`
            : "";
        report(
            `${name}: ${path(details.url)}, same tab ${details.tabId === first.tabId}, same frame ${
                details.frameId === first.frameId
            }${transition}`
        );
    }
    report(`frame of a frame: ${first.frameId > 0 && first.parentFrameId >= 0}`);
    const describe = ({ frameType, documentLifecycle }) => `${frameType} ${documentLifecycle}`;
    report(`subframe events: ${[...new Set(events.map(event => describe(event.details)))]}`);
    report(`unmatched listener: ${unmatched}`);
    report(`javascript: URLs: ${javascriptURLs}`);

    report(`getFrame(): ${path(found.url)}, parent ${found.parentFrameId === first.parentFrameId}`);
    report(`getAllFrames(): ${all.some(each => each.frameId === first.frameId && path(each.url) === "pushed#hash")}`);
    report(`tab IDs: ${found.tabId === first.tabId && all.every(frame => frame.tabId === first.tabId)}`);
    report(
        `parent document: ${found.parentDocumentId === sender.documentId && parentDocument.documentId === sender.documentId}`
    );
    report(`top has no parent document: ${all.find(frame => frame.frameId === 0).parentDocumentId === undefined}`);
    report(`getAllFrames() top: ${describe(all.find(frame => frame.frameId === 0))}`);
    report(`getFrame() child: ${describe(found)}, by document: ${describe(byDocument)}`);
    report(`document before commit: ${typeof first.documentId}`);
    report(
        `same document through history updates: ${typeof found.documentId === "string" && firstLoad.slice(1).every(({ details }) => details.documentId === found.documentId)}`
    );
    report(
        `same parent through navigations: ${events.every(({ details }) => details.parentDocumentId === sender.documentId)}`
    );
    const commits = events.filter(event => event.name === "onCommitted");
    report(`new document on navigation: ${commits[1].details.documentId !== found.documentId}`);
    report(
        `by document: ${byDocument?.tabId === tabId && byDocument.frameId === frameId && byDocument.url === found.url}`
    );
    report(`by frame and document: ${byBoth?.documentId === documentId}`);
    report(`wrong tab: ${wrongTab}, wrong frame: ${wrongFrame}, replaced document: ${afterNavigation}`);
    report(`invalid document: ${await getFrame({ documentId: "invalid" })}`);
    report(`missing frame: ${await browser.webNavigation.getFrame({ tabId: first.tabId, frameId: 1e9 })}`);
    try {
        await browser.webNavigation.getAllFrames({ tabId: 1e9 });
    } catch (error) {
        report(`missing tab: ${error.message}`);
    }

    for (const [label, name, ...args] of [
        ["misspelled document", "getFrame", { tabId, frameId: 0, documentID: "other" }],
        ["invalid process", "getFrame", { tabId, frameId: 0, processId: "other" }],
        ["extra frame argument", "getFrame", { tabId, frameId: 0 }, {}],
        ["frame in all frames", "getAllFrames", { tabId, frameId: 0 }],
        ["boxed tab ID", "getAllFrames", { tabId: new Number(tabId) }],
        ["extra tab argument", "getAllFrames", { tabId }, 1],
    ]) {
        try {
            await browser.webNavigation[name](...args);
            report(`${label}: resolved`);
        } catch (error) {
            report(`${label}: ${error.message}`);
        }
    }

    // A frame whose navigation fails sees it end with an error, and then shows that it failed.
    // NB: Nothing listens on port 2.
    const refusedURL = `http://${url.hostname}:2/refused`;
    const failures = () => events.filter(event => event.details.url === refusedURL);
    const failingFrame = document.createElement("iframe");
    failingFrame.src = refusedURL;
    document.body.appendChild(failingFrame);
    await until(() => failures().some(event => event.name === "onErrorOccurred"));
    for (const { name, details } of failures()) report(`${name}: refused${details.error ? `, ${details.error}` : ""}`);
    const failed = failures()[0].details;
    const failedFrame = await browser.webNavigation.getFrame({ tabId: failed.tabId, frameId: failed.frameId });
    report(`failed frame: ${failedFrame.url === refusedURL}, error occurred ${failedFrame.errorOccurred}`);

    // A tab that the page opens tells which tab opened it. Its initial about:blank document, whose URL the page updates
    // before that document's load is told of, tells of the update after its load.
    const opened = window.open(second);
    // NB: The base URL of the about:blank document is that of this page, so the URL is absolute.
    opened.history.replaceState(null, "", earlyURL);
    await until(() => count("onCreatedNavigationTarget") === 1);
    await until(() => earlyUpdates.some(update => update.name === "onHistoryStateUpdated"));
    const created = events.find(event => event.name === "onCreatedNavigationTarget").details;
    report(`new target: ${describe(created)}, top update: ${describe(earlyUpdates[0].details)}`);
    report(
        `onCreatedNavigationTarget: ${path(created.url)}, source tab ${created.sourceTabId === first.tabId}, source frame ${
            created.sourceFrameId === first.parentFrameId
        }, new tab ${created.tabId !== first.tabId}`
    );
    report(
        `early history update: new tab ${earlyUpdates.every(update => update.details.tabId === created.tabId)}, ${earlyUpdates
            .map(update => update.name)
            .join(", ")}`
    );
    opened.close();

    // A tab that the page opens without a URL tells of the load of its about:blank document, and does not tell of its
    // opener again as it navigates later.
    const isOtherTab = tabId => tabId !== first.tabId && tabId !== created.tabId;
    const blank = window.open();
    // NB: Other tabs may load about:blank too, so the events are those of the tab that this page opened.
    const blankTab = () =>
        blankEvents.find(
            event => event.name === "onCreatedNavigationTarget" && event.details.sourceTabId === first.tabId
        );
    await until(() => blankTab() !== undefined);
    const blankTabEvents = () => blankEvents.filter(event => event.details.tabId === blankTab().details.tabId);
    await until(() => blankTabEvents().some(event => event.name === "onCompleted"));
    report(
        `blank tab, about:blank: ${blankTabEvents()
            .map(event => event.name)
            .join(", ")}`
    );
    blank.location.href = second;
    await until(() => events.some(event => event.name === "onCommitted" && isOtherTab(event.details.tabId)));
    report(`blank tab, navigation targets: ${count("onCreatedNavigationTarget")}`);
    blank.close();

    // A new frame whose document.open() updates the URL of its initial about:blank document tells of no update before
    // the load of that document.
    // NB: An earlier frame completed the same URL, so only the events from here on count.
    const openedFrameStart = events.length;
    const openedFrame = document.createElement("iframe");
    document.body.appendChild(openedFrame);
    openedFrame.contentDocument.open();
    openedFrame.contentDocument.write("opened");
    openedFrame.contentDocument.close();
    // NB: The navigation that follows is told of after whatever the Hub told of the document before it.
    openedFrame.src = second;
    await until(() =>
        events
            .slice(openedFrameStart)
            .some(event => event.name === "onCompleted" && event.details.url === second && event.details.frameId !== 0)
    );
    report(`opened frame: ${ownURLEvents.map(event => event.name).join(", ") || "nothing"}`);
    openedFrame.remove();

    // A document whose contents are replaced once it loaded is reported to have loaded once.
    const rewrittenFrame = document.createElement("iframe");
    rewrittenFrame.src = rewritten;
    document.body.appendChild(rewrittenFrame);
    await until(() =>
        events.some(
            event => event.name === "onReferenceFragmentUpdated" && path(event.details.url) === "rewritten#done"
        )
    );
    const loadsOfRewritten = name =>
        events.filter(event => event.name === name && path(event.details.url) === "rewritten").length;
    report(
        `rewritten document: DOMContentLoaded ${loadsOfRewritten("onDOMContentLoaded")}, completed ${loadsOfRewritten("onCompleted")}`
    );
    // NB: The frames of this page, which all have a URL, tell of no about:blank document.
    report(
        `about:blank in frames with a URL: ${blankEvents.filter(event => event.details.tabId === first.tabId).length}`
    );
    parent.postMessage(lines, "*");
})();
