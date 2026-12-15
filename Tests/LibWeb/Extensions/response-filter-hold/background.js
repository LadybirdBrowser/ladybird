// Attaches a filter to the requests of the test that name this extension, which never writes, and lets the test know
// through the server once it got the body, by unblocking the token of the "signal" parameter.
browser.webRequest.onHeadersReceived.addListener(
    details => {
        const url = new URL(details.url);
        if (!url.searchParams.getAll("f").includes(browser.runtime.id)) return;
        const filter = browser.webRequest.filterResponseData(details.requestId);
        let signaled = false;
        filter.ondata = () => {
            if (signaled) return;
            signaled = true;
            fetch(new URL(`/unblock/${url.searchParams.get("signal")}`, url), { mode: "no-cors" });
        };
    },
    { urls: ["*://*.responsefilter.localhost/*"] },
    ["blocking"]
);
