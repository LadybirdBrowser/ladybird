// Writes the text that the test that framed this page sends it to the clipboard, and reads the clipboard back, without
// the user's activation, and answers with what happened.
const describe = promise =>
    promise.then(
        value => `resolved with ${JSON.stringify(value)}`,
        error => `rejected with ${error.name}`
    );
addEventListener("message", async event => {
    const write = await describe(navigator.clipboard.writeText(event.data));
    // NB: After the extension unloads, only the write is asked about, as the background page is gone.
    if (event.data.endsWith("after unload")) {
        parent.postMessage({ write }, "*");
        return;
    }
    const read = await describe(navigator.clipboard.readText());
    // NB: The background page shares the browser's clipboard with copies of this test that run at the same time, so
    //     it reports only whether its calls settled.
    const background = await browser.runtime.sendMessage(`${event.data} in the background`);
    parent.postMessage({ write, read, background }, "*");
});
parent.postMessage("ready", "*");
