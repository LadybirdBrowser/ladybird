// Cancels each request for a web accessible file of the extension that does not carry the secret, as content blockers
// do to keep pages from probing for their files. Once it cancels a top-level navigation, it sends the tab to the page
// with the secret, so that a test sees the cancel before it. A document whose URL pushState() made ".../pushed-state"
// may load the files too, so that a test sees which URL the document has. A request with "hold-and-close" closes the
// tab that made it and is held for ever. A request whose query names a method is let through only when it is made
// with that method.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url.includes("hold-and-close")) {
            browser.tabs.remove(details.tabId);
            return new Promise(() => {});
        }
        if (details.url.includes("?method=")) return { cancel: !details.url.endsWith(`?method=${details.method}`) };
        if (details.url.includes("secret=open") || details.documentUrl?.endsWith("/pushed-state")) return {};
        if (details.type === "main_frame" && details.url.includes("?top"))
            browser.tabs.update(details.tabId, { url: browser.runtime.getURL("war/page.html?secret=open&nest") });
        return { cancel: true };
    },
    { urls: [browser.runtime.getURL("war/*")] },
    ["blocking"]
);
