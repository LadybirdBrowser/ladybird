if (location.search) {
    chrome.runtime.sendMessage(location.search);
} else {
    const send = data => parent.postMessage(data, "*");
    const permission = { permissions: ["sidePanel"] };
    chrome.runtime.onMessage.addListener(path => send({ opened: path }));
    document.addEventListener("click", async () => {
        try {
            const granted = await chrome.permissions.request(permission);
            send({ granted, path: (await chrome.sidePanel.getOptions({})).path });
        } catch (error) {
            send({ error: error.message });
        }
    });
    addEventListener("message", async event => {
        if (event.source !== parent || event.data !== "remove") return;
        const removed = await chrome.permissions.remove(permission);
        const views = chrome.extension.getViews({ type: "sidebar" });
        send({ removed, open: views.map(view => view.location.search) });
    });
    send({ api: typeof chrome.sidePanel });
}
