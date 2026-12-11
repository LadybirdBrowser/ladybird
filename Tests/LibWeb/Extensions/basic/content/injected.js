// A script that an extension page puts into a page with tabs.executeScript(), after a script that set testId in the
// same world. It answers tabs.sendMessage(), sends a message to the extension's pages, and results in what it sees of
// the API.
(() => {
    browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
        if (message === `ping ${testId}`) sendResponse(`pong from ${location.hostname}`);
    });
    browser.runtime.sendMessage({ kind: "injected", id: testId, hostname: location.hostname });
    return `${location.hostname}: ${Object.keys(browser).sort().join(", ")}`;
})();
