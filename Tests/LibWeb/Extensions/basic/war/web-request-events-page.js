// Fetches the URLs that the fragment names, by name, and reports the webRequest events of each, once the last event of
// each arrived.
(async () => {
    const urls = JSON.parse(decodeURIComponent(location.hash.substring(1)));
    const nameOf = url => Object.keys(urls).find(name => urls[name] === url);
    const filter = { urls: ["*://*.webrequest.localhost/*"] };
    const lines = [];
    lines.push(`handlerBehaviorChanged: ${await browser.webRequest.handlerBehaviorChanged()}`);
    lines.push(`calls per 10 minutes: ${browser.webRequest.MAX_HANDLER_BEHAVIOR_CHANGED_CALLS_PER_10_MINUTES}`);

    const events = {};
    const requestIds = {};
    const documentsOf = {};
    const lastEventOf = {};
    const finished = Object.fromEntries(
        Object.keys(urls).map(name => [name, new Promise(resolve => (lastEventOf[name] = resolve))])
    );
    // NB: The background page of the extension holds a request, which the page stops, and then has the background page
    //     cancel. The request had its last event as it stopped.
    const requestWasHeld = new Promise(resolve =>
        browser.runtime.onMessage.addListener(message => {
            if (message.kind === "held" && message.url === urls.held) resolve();
        })
    );
    let headersOfAbortedSent;
    const headersOfAbortedWereSent = new Promise(resolve => (headersOfAbortedSent = resolve));
    const describe = {
        onSendHeaders: details => `${details.requestHeaders === undefined ? "no headers" : "headers"}`,
        onAuthRequired: details =>
            `${details.scheme} ${details.realm} ${details.isProxy} ${details.challenger.host === new URL(details.url).hostname}`,
        onResponseStarted: details => `${details.statusCode} ${details.fromCache}`,
        onBeforeRedirect: details => `${details.statusCode} to ${nameOf(details.redirectUrl)}`,
        onCompleted: details => {
            const contentType = details.responseHeaders?.find(header => header.name.toLowerCase() === "content-type");
            return `${details.statusCode} ${contentType?.value}`;
        },
        onErrorOccurred: details => details.error,
    };
    // NB: No request is of a tab or a window with such an ID.
    let otherTabRequests = 0;
    browser.webRequest.onCompleted.addListener(() => ++otherTabRequests, { ...filter, tabId: 999999 });
    browser.webRequest.onCompleted.addListener(() => ++otherTabRequests, { ...filter, windowId: 999999 });
    for (const event of Object.keys(describe)) {
        const extraInfoSpec = {
            onSendHeaders: ["requestHeaders"],
            onAuthRequired: ["blocking"],
            onCompleted: ["responseHeaders"],
        }[event];
        browser.webRequest[event].addListener(
            details => {
                const name = nameOf(details.url);
                if (name === undefined) return;
                (events[name] ??= []).push(`${event} ${describe[event](details)}`);
                (requestIds[name] ??= new Set()).add(details.requestId);
                (documentsOf[name] ??= new Set()).add(`${details.documentUrl} ${details.initiator}`);
                if (event === "onCompleted" || event === "onErrorOccurred" || event === "onBeforeRedirect")
                    lastEventOf[name]();
                if (event === "onSendHeaders" && name === "aborted") headersOfAbortedSent();
                // NB: The answer of a listener of onAuthRequired is not used yet, so this leaves the response alone.
                if (event === "onAuthRequired") return { cancel: true };
            },
            filter,
            extraInfoSpec
        );
    }
    // NB: The listeners are added once the Hub answers a call that the page makes after them.
    await browser.runtime.sendMessage({ kind: "ping" });
    // NB: The URL of the document changes, but not its origin, so the events name the new URL.
    location.hash = "changed";

    for (const name of Object.keys(urls)) {
        if (name === "target" || name === "endedTarget" || name === "manualTarget" || name === "frameTarget") continue;
        if (name === "frame") {
            // NB: A frame follows the redirect of its navigation to another site.
            const iframe = document.createElement("iframe");
            iframe.src = urls.frame;
            document.body.appendChild(iframe);
            await finished.frame;
            await finished.frameTarget;
            lines.push("frame:");
            for (const line of events.frame) lines.push(`    ${line}`);
            for (const line of events.frameTarget) lines.push(`    target: ${line}`);
            const ids = new Set([...requestIds.frame, ...requestIds.frameTarget]);
            lines.push(`    one requestId for both: ${ids.size === 1}`);
            continue;
        }
        let result;
        try {
            // NB: The server holds the response to this request until the test lets it go, so the page stops it.
            const controller = new AbortController();
            if (name === "aborted") headersOfAbortedWereSent.then(() => controller.abort());
            if (name === "held") requestWasHeld.then(() => controller.abort());
            // NB: A redirect that the page does not follow ends the request, so a later request for its target is
            //     another one.
            const redirect = name === "manual" ? "manual" : "follow";
            const response = await fetch(urls[name], {
                signal: controller.signal,
                redirect: name === "manualStopped" ? "manual" : redirect,
            });
            result = `${response.status}`;
            // NB: The page stops the load of a redirect that it does not follow.
            if (name === "manualStopped") controller.abort();
        } catch (error) {
            result = error.name;
        }
        await finished[name];
        if (name === "redirect") await finished.target;
        if (name === "ended") await finished.endedTarget;
        if (name === "held") await browser.runtime.sendMessage({ kind: "cancel held", url: urls.held });
        lines.push(`${name}: ${result}`);
        for (const line of events[name]) lines.push(`    ${line}`);
        if (name === "completed") {
            const expected = `${location.href} ${location.origin}`;
            lines.push(`    document of each event: ${[...documentsOf.completed].join() === expected}`);
        }
        if (name === "redirect" || name === "ended") {
            const target = name === "redirect" ? "target" : "endedTarget";
            for (const line of events[target]) lines.push(`    target: ${line}`);
            const ids = new Set([...requestIds[name], ...requestIds[target]]);
            lines.push(`    one requestId for both: ${ids.size === 1}`);
        }
        if (name === "manual") {
            await fetch(urls.manualTarget);
            await finished.manualTarget;
            for (const line of events.manualTarget) lines.push(`    later request for the target: ${line}`);
            const ids = new Set([...requestIds.manual, ...requestIds.manualTarget]);
            lines.push(`    another requestId for it: ${ids.size === 2}`);
        }
    }
    lines.push(`requests of another tab or window: ${otherTabRequests}`);
    parent.postMessage(lines, "*");
})();
