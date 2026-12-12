// Opens a port to the background page and sends it a message that it never answers, then tells the window that opened
// the page what happens to them, and to the calls it makes once the port closes, as when the extension unloads.
(() => {
    const id = browser.runtime.id;
    const report = (step, value) => opener?.postMessage({ id, step, value }, "*");
    const describe = promise =>
        promise.then(
            value => `resolved ${JSON.stringify(value)}`,
            error => `rejected: ${error.message}`
        );

    const port = browser.runtime.connect({ name: "content" });
    port.onMessage.addListener(message => report("port message", message));
    port.onDisconnect.addListener(async () => {
        report("disconnected", true);
        report("echo", await describe(browser.runtime.sendMessage("echo")));
        report("storage", await describe(browser.storage.local.get("key")));
    });
    describe(browser.runtime.sendMessage("hold")).then(result => report("hold", result));
    port.postMessage("ping");
})();
