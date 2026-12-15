// Injects inject.js at document_start into each page of the test that loaded this copy of the extension, as it commits.
browser.webNavigation.onCommitted.addListener(
    details => {
        if (new URL(details.url).searchParams.get("id") !== browser.runtime.id) return;
        browser.tabs.executeScript(details.tabId, {
            frameId: details.frameId,
            runAt: "document_start",
            file: "/inject.js",
        });
    },
    { url: [{ hostSuffix: ".trustedtypes.localhost" }] }
);
