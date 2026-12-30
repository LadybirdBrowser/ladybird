const api = browser.sidePanel;
const send = data => parent.postMessage(data, "*");
const result = async promise => {
    try {
        return (await promise) ?? "ok";
    } catch (error) {
        return error.message;
    }
};
browser.runtime.onMessage.addListener(message => send(message));
(async () => {
    const { id: tabId, windowId } = await browser.tabs.getCurrent();
    if (!api) return send({ initial: "no sidePanel" });
    for (const name of ["onOpened", "onClosed"])
        api[name].addListener(info => send({ event: name, path: info.path, own: info.windowId === windowId }));
    const options = async details => {
        const value = await api.getOptions(details);
        return [value.path, value.enabled, value.tabId === tabId];
    };
    const initial = [
        await api.getLayout(),
        await api.getPanelBehavior(),
        await options({}),
        await browser.sidebarAction.getTitle({}),
        await result(api.open({ windowId })),
        await result(api.close({})),
    ];
    await api.setOptions({ tabId, enabled: false });
    initial.push(await options({ tabId }), await options({}));
    await api.setOptions({ tabId, path: "panel.html?tab", enabled: true });
    await api.setOptions({ path: "panel.html?global" });
    initial.push(await options({ tabId }), await options({}));
    let target = { tabId };
    browser.action.onClicked.addListener(async () => {
        const opened = await result(api.open(target));
        send({ opened });
    });
    addEventListener("message", async event => {
        if (event.source !== parent) return;
        const isOpen = () => browser.sidebarAction.isOpen({ windowId });
        const closeTab = async id => {
            const answer = await result(api.close({ tabId: id }));
            return answer === `No active tab-specific side panel for tabId: ${id}` ? "no tab panel" : answer;
        };
        if (event.data.otherTab !== undefined) {
            const other = event.data.otherTab;
            const close = [await closeTab(other), await isOpen()];
            await api.setOptions({ tabId: other, path: "panel.html?other" });
            close.push(await closeTab(other), await isOpen());
            close.push(await result(api.close({ windowId })), await isOpen());
            await api.setOptions({ enabled: false });
            const error = await result(api.close({ windowId }));
            close.push(error === `No active side panel for windowId: ${windowId}`, await isOpen());
            close.push(await closeTab(tabId), await isOpen(), await closeTab(tabId));
            await api.setOptions({ enabled: true });
            await browser.sidebarAction.setPanel({ windowId, panel: "/panel.html?window" });
            target = { windowId };
            send({ close });
        }
        if (event.data === "change window")
            await browser.sidebarAction.setPanel({ windowId, panel: "/panel.html?changed" });
        if (event.data === "reset window") await browser.sidebarAction.setPanel({ windowId, panel: null });
        if (event.data === "close") {
            const global = [await closeTab(tabId), await isOpen()];
            global.push(await result(api.close({ windowId })), await isOpen());
            send({ global });
            await api.setPanelBehavior({ openPanelOnActionClick: true });
            send({ behavior: await api.getPanelBehavior() });
        }
        if (event.data === "disable") await api.setOptions({ tabId, enabled: false });
    });
    send({ initial });
})().catch(error => send({ initial: error.message }));
