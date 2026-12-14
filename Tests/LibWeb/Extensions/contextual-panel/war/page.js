const api = browser.sidePanel;
const send = data => parent.postMessage({ name: location.hash, ...data }, "*");
const events = [];
for (const name of ["onOpened", "onClosed"]) {
    api[name].addListener(info => events.push([name, info.path, "tabId" in info]));
}
browser.runtime.onMessage.addListener(send);
let target;
browser.action.onClicked.addListener(() => {
    if (!target) return send({ clicked: true });
    api.open(target).then(
        () => send({ opened: true }),
        error => send({ error: error.message })
    );
});
addEventListener("message", async event => {
    if (event.source !== parent) return;
    try {
        const { options, toolbar, open, close, enabled, popup } = event.data;
        const { windowId } = await browser.tabs.getCurrent();
        if (toolbar) await api.setPanelBehavior({ openPanelOnActionClick: true });
        if (options) await api.setOptions(options);
        if (open) target = open === "window" ? { windowId } : open;
        if (close) await api.close(close);
        if (enabled === false) await browser.action.disable();
        if (enabled === true) await browser.action.enable();
        if (popup !== undefined) await browser.action.setPopup({ popup });
        if (Object.keys(event.data).length) return send({ state: null });
        const views = browser.extension.getViews({ type: "sidebar", windowId });
        const panels = views.map(view => {
            const visits = (view.visits ??= 0);
            if (!view.document.hidden) ++view.visits;
            return [view.location.pathname, view.document.visibilityState, visits];
        });
        send({ state: { panels: panels.sort(), events: events.splice(0) } });
    } catch (error) {
        send({ error: error.message });
    }
});
send({ ready: true });
