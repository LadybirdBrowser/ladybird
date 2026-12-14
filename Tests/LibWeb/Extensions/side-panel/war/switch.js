(async () => {
    const api = browser.sidePanel;
    const { id: tabId, windowId } = await browser.tabs.getCurrent();
    const send = data => parent.postMessage(data, "*");
    const events = [];
    const panels = () => browser.extension.getViews({ type: "sidebar", windowId });
    const scope = info => (info.tabId === tabId ? "tab" : "window");
    api.onOpened.addListener(info => events.push(["onOpened", scope(info)]));
    api.onClosed.addListener(info => events.push(["onClosed", scope(info), panels().length]));
    browser.runtime.onMessage.addListener(message => send(message));
    if (location.search !== "?global") await api.setOptions({ enabled: false });
    await api.setOptions({ tabId, path: "panel.html?first" });
    browser.action.onClicked.addListener(() => api.open({ tabId }).catch(error => send({ error: error.message })));
    addEventListener("message", async event => {
        if (event.source !== parent) return;
        if (event.data.disable !== undefined) await api.setOptions({ tabId: event.data.disable, enabled: false });
        if (event.data === "close") await api.close({ tabId });
        const open = await browser.sidebarAction.isOpen({ windowId });
        const views = panels();
        const states = views.map(view => [view.document.visibilityState, (view.visits ??= 0)]).sort();
        for (const view of views) if (!view.document.hidden) ++view.visits;
        send({ open, states, events: events.splice(0) });
    });
    const { enabled, path, tabId: owner } = await api.getOptions({ tabId });
    send({ ready: true, global: (await api.getOptions({})).enabled, tab: { enabled, path, own: owner === tabId } });
})().catch(error => parent.postMessage({ error: error.message }, "*"));
