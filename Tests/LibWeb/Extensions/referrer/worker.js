importScripts("requests.js");
addEventListener("message", async event => {
    await requestInOneWay(event.data);
    postMessage("done");
});
