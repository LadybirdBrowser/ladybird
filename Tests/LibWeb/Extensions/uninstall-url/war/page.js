// Sets the URL that opens once the extension is removed, as the parent asks, and reports how the call settled.
addEventListener("message", async event => {
    let result;
    try {
        // NB: An object that serializes to the empty string, which cannot be posted.
        const url = event.data === "toJSON" ? { toJSON: () => "" } : event.data;
        const args = Array.isArray(url) ? url : [url];
        result = `resolved ${await browser.runtime.setUninstallURL(...args)}`;
    } catch (error) {
        result = `rejected ${error.message}`;
    }
    parent.postMessage(result, "*");
});
parent.postMessage("ready", "*");
