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
        await check("close", { windowId, tabID: tabId });
        await check("close", { windowId }, { tabId });
        send({ accepted, stillOpen: await browser.sidebarAction.isOpen({ windowId }) });
        await api.close({ windowId });
    };
    const accepted = [];
    const check = async (method, ...args) => {
        try {
            await chrome.sidePanel[method](...args);
            accepted.push(method);
        } catch {}
    };
    await check("setOptions", { tabID: tabId, enabled: false });
    await check("setOptions", { tabId: { toJSON: () => undefined }, enabled: false });
    await check("setOptions", { path: { toJSON: () => "panel.html?wrong" } });
    await check("setOptions", { enabled: { toJSON: () => false } });
    await check("setPanelBehavior", { openPanelOnActionClick: { toJSON: () => true } });
    await check("setOptions", { path: "panel.html?wrong" }, { tabId });
    await check("getOptions", { windowId });
    await check("getOptions");
    await check("setPanelBehavior", { tabId, openPanelOnActionClick: true });
    await check("getPanelBehavior", { tabId });
    await check("getLayout", {});
    send({
        accepted,
        defaults: await options(),
        clickOpensPanel: (await api.getPanelBehavior()).openPanelOnActionClick,
    });
    if (accepted.length) throw new Error("Invalid side panel options were accepted");
    await api.setOptions({ tabId: null, enabled: null, path: null });
    await api.setOptions(Object.create({ enabled: false }));
    const defaults = await api.getOptions({ tabId: null });
    send({ enabled: defaults.enabled, path: defaults.path });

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
