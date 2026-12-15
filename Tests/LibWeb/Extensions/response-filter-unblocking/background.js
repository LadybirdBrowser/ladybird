// Without webRequestBlocking, no filter attaches, not even while a listener handles the request.
let lines;
let waiter;
browser.webRequest.onHeadersReceived.addListener(
    details => {
        if (!new URL(details.url).searchParams.getAll("f").includes(browser.runtime.id)) return;
        const filter = browser.webRequest.filterResponseData(details.requestId);
        filter.onerror = () => {
            lines = [`${filter.status} ${filter.error}`];
            waiter?.(lines);
        };
    },
    { urls: ["*://*.responsefilter.localhost/*"] }
);
browser.runtime.onMessage.addListener(() =>
    lines ? Promise.resolve(lines) : new Promise(resolve => (waiter = resolve))
);
