const channel = new BroadcastChannel(location.search);
channel.onmessage = () => {
    window.close();
    if (!window.closed) channel.postMessage("still here");
};
addEventListener("load", async () => {
    // A tab with only the initial entry is already closable by script.
    history.pushState(null, "", "#second");
    const popped = new Promise(resolve => addEventListener("popstate", resolve, { once: true }));
    history.back();
    await popped;
    channel.postMessage(history.length);
});
