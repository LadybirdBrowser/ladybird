const api = browser.sidebarAction;
const send = data => parent.postMessage(data, "*");
browser.runtime.onMessage.addListener(message => send(message));
const rejection = async promise => {
    try {
        await promise;
        return "resolved";
    } catch (error) {
        return error.message;
    }
};
let command;
browser.action.onClicked.addListener(async () => {
    try {
        await api[command]();
        send({ result: [command, await api.isOpen({})] });
    } catch (error) {
        send({ result: error.message });
    }
});
addEventListener("message", async event => {
    if (event.source !== parent) return;
    try {
        const { id: tabId, windowId } = await browser.tabs.getCurrent();
        if (event.data === "values") {
            const values = async details => [
                new URL(await api.getPanel(details)).pathname,
                await api.getTitle(details),
            ];
            const result = [await values({}), await api.isOpen({ windowId })];
            await api.setPanel({ panel: "/panel.html?global" });
            await api.setTitle({ title: "Global" });
            await api.setPanel({ tabId, panel: "other.html" });
            await api.setTitle({ tabId, title: "Tab" });
            await api.setIcon({ tabId, path: { 16: "icon.png" } });
            result.push(await values({ tabId }), await values({}));
            await api.setTitle({ tabId, title: null });
            await api.setPanel({ tabId, panel: "" });
            await api.setIcon({ tabId, path: null });
            result.push(await values({ tabId }), new URL(await api.getPanel({ tabId })).search);
            await api.setPanel({ panel: null });
            result.push(new URL(await api.getPanel({ tabId })).search);
            result.push(await rejection(api.getTitle({ tabId, windowId })));
            result.push(await rejection(api.setPanel({ panel: "https://example.com/" })));
            for (const name of ["open", "close", "toggle"]) result.push(await rejection(api[name]()));
            result.push(
                await new Promise(resolve =>
                    chrome.sidebarAction.open(() => resolve(chrome.runtime.lastError?.message ?? "resolved"))
                )
            );
            send({ result });
        } else if (event.data === "override") {
            await api.setPanel({ tabId, panel: "/panel.html?second" });
            send({ result: await api.isOpen({ windowId }) });
        } else {
            command = event.data;
            send({ armed: true });
        }
    } catch (error) {
        send({ result: error.message });
    }
});
send({ ready: true });
