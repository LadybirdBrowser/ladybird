// Sets the URL that opens once the extension is removed, as the parent asks, and reports how the call settled.
addEventListener("message", async event => {
    let result;
    try {
        result = `resolved ${await browser.runtime.setUninstallURL(
            // NB: An object that serializes to the empty string, which cannot be posted.
            event.data === "toJSON" ? { toJSON: () => "" } : event.data
        )}`;
    } catch (error) {
        result = `rejected ${error.message}`;
    }
    parent.postMessage(result, "*");
});
parent.postMessage("ready", "*");
