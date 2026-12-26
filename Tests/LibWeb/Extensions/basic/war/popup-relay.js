// Relays between the page that embeds this one and the extension's popup, which only a page of the extension can reach
// over a BroadcastChannel. It also reports which process hosts the extension's pages, and opens the popup when asked.
const channel = new BroadcastChannel("popup");
channel.onmessage = event => parent.postMessage(event.data, "*");
addEventListener("message", async event => {
    if (event.data.type !== "open popup") {
        channel.postMessage(event.data);
        return;
    }
    let result;
    try {
        await browser.browserAction.openPopup(...(event.data.args ?? []));
        result = "opened";
    } catch (error) {
        result = error.message;
    }
    parent.postMessage({ type: "open popup result", token: event.data.token, result }, "*");
});
parent.postMessage({ type: "relay ready", processId: internals.webContentProcessId() }, "*");
