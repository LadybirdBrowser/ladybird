addEventListener("message", async event => {
    if (event.data?.request === undefined) return;
    await requestInOneWay(event.data.request);
    event.source.postMessage({ answer: "done" }, "*");
});
