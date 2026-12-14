// Cancels each request for a web accessible file of the extension that does not carry the secret, as content blockers
// do to keep pages from probing for their files.
browser.webRequest.onBeforeRequest.addListener(
    details => (details.url.endsWith("?secret=open") ? {} : { cancel: true }),
    { urls: [browser.runtime.getURL("war/*")] },
    ["blocking"]
);
