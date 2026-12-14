(async () => {
    const api = browser.sidePanel;
    const { id: tabId, windowId } = await browser.tabs.getCurrent();
    const send = data => parent.postMessage(data, "*");
    const once = (event, matches) =>
        new Promise(resolve => {
            const listener = value => {
                if (!matches(value)) return;
                event.removeListener(listener);
                resolve(value);
            };
            event.addListener(listener);
        });
    const open = target =>
        new Promise((resolve, reject) => {
            const listener = () => {
                browser.action.onClicked.removeListener(listener);
                api.open(target).then(resolve, reject);
            };
            browser.action.onClicked.addListener(listener);
            send({ click: true });
        });
    for (const mode of ["window", "close", "toggle", "tab"]) {
        const target = mode === "tab" ? { tabId } : { windowId };
        const closed = once(api.onClosed, () => true);
        const armed = once(browser.runtime.onMessage, message => message.armed === mode);
        await api.setOptions({ ...(mode === "tab" ? target : {}), path: `closer.html?${mode}` });
        await open(target);
        if (mode === "close" || mode === "toggle") {
            await armed;
            send({ click: true });
        }
        const info = await closed;
        const views = browser.extension.getViews({ type: "sidebar", windowId });
        send({
            mode,
            ofTab: info.tabId === tabId,
            open: await browser.sidebarAction.isOpen({ windowId }),
            views: views.length,
        });
    }
    send({ done: true });
})().catch(error => parent.postMessage({ error: error.message }, "*"));
