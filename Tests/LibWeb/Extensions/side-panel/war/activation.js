(async () => {
    if (location.search === "?child") return opener.postMessage(await browser.tabs.getCurrent(), "*");
    const { id: windowId } = await browser.windows.getCurrent();
    if (!location.search) {
        const send = data => parent.postMessage(data, "*");
        browser.runtime.onMessage.addListener(message => send(message));
        await browser.sidePanel.setOptions({ path: "war/activation.html?panel" });
        browser.action.onClicked.addListener(() =>
            browser.sidePanel.open({ windowId }).catch(error => send({ error: error.message }))
        );
        return send({ ready: true });
    }
    const active = async () => (await browser.tabs.query({ active: true, windowId }))[0].id;
    const original = await active();
    const describe = async tab => ({
        active: tab.active,
        sameWindow: tab.windowId === windowId,
        originalStillActive: (await active()) === original,
    });
    const created = await browser.tabs.create({ active: false });
    const create = await describe(created);
    await browser.tabs.remove(created.id);
    const child = window.open("?child");
    if (!child) throw new Error("window.open was blocked");
    const opened = await new Promise(resolve => {
        addEventListener("message", event => {
            if (event.source === child) resolve(event.data);
        });
    });
    const open = await describe(opened);
    child.close();
    await browser.runtime.sendMessage({ create, open });
})().catch(error => {
    const data = { error: error.message };
    if (location.search) browser.runtime.sendMessage(data);
    else parent.postMessage(data, "*");
});
