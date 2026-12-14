if (location.search) {
    chrome.runtime.sendMessage({ loaded: location.search });
} else {
    const send = data => parent.postMessage(data, "*");
    const permission = { permissions: ["sidePanel"] };
    let tabId;
    let removed = false;
    chrome.runtime.onMessage.addListener(send);
    chrome.action.onClicked.addListener(tab => send({ clicked: "url" in tab }));
    addEventListener("message", async event => {
        if (event.source !== parent) return;
        if (event.data.tabId) {
            tabId = event.data.tabId;
            await chrome.sidePanel.setOptions({ tabId, path: "page.html?tab" });
        } else if (event.data === "disable") {
            await chrome.action.disable();
        } else if (event.data === "enable") {
            await chrome.action.enable();
        } else if (event.data === "popup") {
            await chrome.action.setPopup({ popup: "page.html?popup" });
        } else {
            const tab = await chrome.tabs.getCurrent();
            return send({ access: "url" in tab });
        }
        send({ ready: true });
    });
    document.addEventListener("click", async () => {
        try {
            if (!tabId) {
                await chrome.permissions.request(permission);
                await chrome.sidePanel.setOptions({ path: "page.html?global" });
                await chrome.sidePanel.setPanelBehavior({ openPanelOnActionClick: true });
                send({ granted: true });
            } else if (!removed) {
                await chrome.sidePanel.open({ tabId });
                removed = await chrome.permissions.remove(permission);
                send({ removed });
            } else {
                await chrome.permissions.request(permission);
                const closed = [];
                chrome.sidePanel.onClosed.addListener(info => closed.push(info.path));
                const { windowId } = await chrome.tabs.getCurrent();
                await chrome.sidePanel.close({ windowId });
                await chrome.tabs.getCurrent();
                send({ closed });
            }
        } catch (error) {
            send({ error: error.message });
        }
    });
    send({ ready: true });
}
