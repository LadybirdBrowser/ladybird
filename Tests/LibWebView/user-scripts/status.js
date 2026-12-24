addEventListener("message", async event => {
    if (event.source !== parent || event.data !== "status") return;
    const result = await chrome.runtime.sendMessage("status");
    parent.postMessage(result, "*");
});
