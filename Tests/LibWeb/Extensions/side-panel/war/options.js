(async () => {
    const api = browser.sidePanel;
    const { id: tabId, windowId } = await browser.tabs.getCurrent();
    const send = data => parent.postMessage(data, "*");
    const result = async promise => {
        try {
            await promise;
            return "ok";
        } catch (error) {
            return error.message.replace(`tabId: ${tabId}`, "tabId: TAB");
        }
    };
    const options = async () => {
        const value = await api.getOptions({ tabId });
        return { own: value.tabId === tabId, enabled: value.enabled, hasPath: "path" in value, path: value.path };
    };
    const click = target =>
        new Promise(resolve => {
            const listener = () => {
                browser.action.onClicked.removeListener(listener);
                resolve(result(api.open(target)));
            };
            browser.action.onClicked.addListener(listener);
            send({ ready: true });
        });
    const checkWindowPanel = async target => {
        const once = event =>
            new Promise(resolve => {
                const listener = value => {
                    event.removeListener(listener);
                    resolve(value);
                };
                event.addListener(listener);
            });
        const panel = once(browser.runtime.onMessage);
        const shown = once(api.onOpened);
        const open = await click(target);
        if (open !== "ok") throw new Error(open);
        const info = await shown;
        send({ windowPanel: info.windowId === windowId && !("tabId" in info), panel: (await panel).panel });
        if (target.tabId) {
            await api.setOptions({ tabId, enabled: false });
            send({ disabledOnActiveTab: await browser.sidebarAction.isOpen({ windowId }) });
        }
        await api.close({ windowId });
    };
    await checkWindowPanel({ tabId });
    const paths = [(await api.getOptions({})).path];
    for (const enabled of [false, true]) {
        await api.setOptions({ enabled });
        await api.setOptions({ tabId, enabled: true });
        const open = await click({ tabId });
        if (open === "ok" && enabled) await api.close({ windowId });
        send({ enabled, open, options: await options(), close: await result(api.close({ tabId })) });
    }
    await checkWindowPanel({ windowId });
    await api.setOptions({ tabId, path: "panel.html?own" });
    await api.setOptions({ tabId, enabled: false });
    await api.setOptions({ tabId, enabled: true });
    send({ retained: await options(), close: await result(api.close({ tabId })) });
    for (const path of ["panel.html?own", "/panel.html", "./panel.html?global#top"]) {
        await api.setOptions({ path });
        paths.push((await api.getOptions({})).path);
    }
    send({ paths });
})().catch(error => parent.postMessage({ error: error.message }, "*"));
