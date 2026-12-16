addEventListener(
    "message",
    async ({ data }) => {
        const requests = new Set();
        const locations = new Map();
        const redirects = new Map();
        const filter = { urls: [`http://${new URL(data.start).hostname}/*`], types: ["main_frame"] };
        browser.webRequest.onBeforeRequest.addListener(
            details => {
                requests.add(details.url);
            },
            filter,
            ["blocking"]
        );
        browser.webRequest.onHeadersReceived.addListener(
            details => {
                for (const header of details.responseHeaders) {
                    if (header.name.toLowerCase() === "location") locations.set(details.url, header.value);
                }
            },
            filter,
            ["responseHeaders", "blocking"]
        );
        const redirected = new Promise(resolve => {
            browser.webRequest.onBeforeRedirect.addListener(details => {
                redirects.set(details.url, details.redirectUrl);
                if (redirects.has(data.start) && redirects.has(data.end)) resolve();
            }, filter);
        });
        const committed = new Promise(resolve => {
            browser.webNavigation.onCommitted.addListener(details => {
                if (details.url === data.page) resolve();
                if (details.url === data.removeTab) browser.tabs.remove(details.tabId);
                if (details.url === data.closeWindow) parent.postMessage({ tabId: details.tabId }, "*");
            });
        });
        await browser.tabs.query({});
        parent.postMessage({ listening: true }, "*");
        await Promise.all([committed, redirected]);
        addEventListener(
            "message",
            () => {
                parent.postMessage(
                    {
                        observed: true,
                        start: requests.has(data.start),
                        page: requests.has(data.page),
                        silent: requests.has(data.silent),
                        redirect: locations.get(data.start) === data.page && redirects.get(data.start) === data.page,
                        callback: locations.get(data.end) === data.final && redirects.get(data.end) === data.final,
                    },
                    "*"
                );
            },
            { once: true }
        );
        parent.postMessage({ committed: true }, "*");
    },
    { once: true }
);
parent.postMessage({ observer: true }, "*");
