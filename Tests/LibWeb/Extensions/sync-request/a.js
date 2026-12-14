// A blocking listener sees every request, also those of this page. It cancels the requests for one host, and lets a
// report through only once the request that b.js made to that host failed after the listener cancelled it.
let listenerCancelled = false;
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url.startsWith("http://sync-request-cancel.localhost/")) {
            listenerCancelled = true;
            return { cancel: true };
        }
        if (details.url.includes("/sync-request-report-"))
            return cancelled.then(wasCancelled => ({ cancel: !wasCancelled }));
        return {};
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);
