// The listener cancels the requests of web pages for one path, also while a page of this extension waits in a
// synchronous request for the same URL.
browser.webRequest.onBeforeRequest.addListener(
    details => ({ cancel: !details.originUrl?.startsWith("moz-extension:") }),
    { urls: ["*://*/*sync-request-overlap-*"] },
    ["blocking"]
);
