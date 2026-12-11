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
    const lastEventOf = {};
    const finished = Object.fromEntries(
        Object.keys(urls).map(name => [name, new Promise(resolve => (lastEventOf[name] = resolve))])
    );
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
                if (event === "onCompleted" || event === "onErrorOccurred" || event === "onBeforeRedirect")
                    lastEventOf[name]();
                // NB: A blocking listener of onAuthRequired cannot answer, so this leaves the response alone.
                if (event === "onAuthRequired") return { cancel: true };
            },
            filter,
            extraInfoSpec
        );
    }
    // NB: The listeners are added once the Hub answers a call that the page makes after them.
    await browser.runtime.sendMessage({ kind: "ping" });

    for (const name of Object.keys(urls)) {
        if (name === "target") continue;
        let result;
        try {
            const response = await fetch(urls[name]);
            result = `${response.status}`;
        } catch (error) {
            result = error.name;
        }
        await finished[name];
        if (name === "redirect") await finished.target;
        lines.push(`${name}: ${result}`);
        for (const line of events[name]) lines.push(`    ${line}`);
        if (name === "redirect") {
            for (const line of events.target) lines.push(`    target: ${line}`);
            const ids = new Set([...requestIds.redirect, ...requestIds.target]);
            lines.push(`    one requestId for both: ${ids.size === 1}`);
        }
    }
    parent.postMessage(lines, "*");
})();
