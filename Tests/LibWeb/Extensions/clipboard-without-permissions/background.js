// Writes the text that a page of the extension sends to the clipboard, and reads the clipboard back, from the
// background page, which no view shows, and answers whether that worked.
browser.runtime.onMessage.addListener(async text => {
    const settle = promise =>
        promise.then(
            () => "resolved",
            error => `rejected with ${error.name}`
        );
    return {
        write: await settle(navigator.clipboard.writeText(text)),
        read: await settle(navigator.clipboard.readText()),
    };
});
