// Opens a port to the background page and sends it a message that it never answers, then tells the window that opened
// the page what happens to them, and to the calls it makes once the port closes, as when the extension unloads. Asks
// the extension to reload once the window that opened the page says to, by its ID.
(() => {
    const id = browser.runtime.id;
    const report = (step, value) => opener?.postMessage({ id, step, value }, "*");
    addEventListener("message", event => {
        // NB: The content scripts of other copies of the extension run in the page too.
        if (event.data?.invalidReload === id)
            describe(browser.runtime.sendMessage("invalid reload")).then(result => report("invalid reload", result));
        if (event.data?.reload === id) browser.runtime.sendMessage("reload");
        if (event.data?.inject === id) {
            describe(browser.runtime.sendMessage("inject")).then(async result => {
                report("inject", result);
                report("echo after own injection", await describe(browser.runtime.sendMessage("echo")));
            });
        }
        if (event.data?.retry === id)
            describe(browser.runtime.sendMessage("echo")).then(result => report("echo after injection", result));
    });
    report("base URL", browser.runtime.getURL(""));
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
