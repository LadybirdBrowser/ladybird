// Asks the background page for its report, whether it started before or after this page.
const channel = new BroadcastChannel("background");
channel.onmessage = event => {
    if (event.data.type === "ready") {
        channel.postMessage("ping");
        return;
    }
    if (event.data.type === "report") {
        channel.close();
        parent.postMessage(event.data.report, "*");
    }
};
channel.postMessage("ping");
