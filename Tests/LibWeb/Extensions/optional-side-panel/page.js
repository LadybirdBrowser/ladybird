if (location.search) {
    chrome.runtime.sendMessage(location.search);
} else {
    const send = data => parent.postMessage(data, "*");
    const permission = { permissions: ["sidePanel"] };
    const view = () => chrome.extension.getViews({ type: "sidebar" })[0];
    let panel;
    let documentOfPanel;
    chrome.runtime.onMessage.addListener(path => {
        documentOfPanel = view().document;
        send({ opened: path });
    });
    document.addEventListener("click", async () => {
        try {
            if (!panel) {
                const granted = await chrome.permissions.request(permission);
                panel = chrome.sidePanel;
                await panel.setOptions({ path: "page.html?chosen" });
                await panel.setPanelBehavior({ openPanelOnActionClick: true });
                send({ granted, path: (await panel.getOptions({})).path });
            } else if (!documentOfPanel) {
                const { id: windowId } = await chrome.windows.getCurrent();
                await panel.open({ windowId });
            } else {
                const granted = await chrome.permissions.request(permission);
                const { path } = await chrome.sidePanel.getOptions({});
                const { openPanelOnActionClick } = await panel.getPanelBehavior();
                send({ granted, path, openPanelOnActionClick, sameDocument: view()?.document === documentOfPanel });
            }
        } catch (error) {
            send({ error: error.message });
        }
    });
    addEventListener("message", async event => {
        if (event.source !== parent || event.data !== "remove") return;
        const removed = await chrome.permissions.remove(permission);
        let failure;
        try {
            failure = await panel.getOptions({}).then(
                () => "resolved",
                () => "rejected"
            );
        } catch (error) {
            failure = error.message;
        }
        send({ removed, api: typeof chrome.sidePanel, failure, sameDocument: view()?.document === documentOfPanel });
    });
    send({ api: typeof chrome.sidePanel });
}
