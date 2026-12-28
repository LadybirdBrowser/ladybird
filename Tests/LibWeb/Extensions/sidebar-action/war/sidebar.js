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
    if (!command) return;
    try {
        if (Array.isArray(command)) await Promise.all(command.map(name => api[name]()));
        else await api[command]();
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
        } else if (event.data === "invalid") {
            const accepted = [];
            const check = async (name, ...args) => {
                try {
                    await api[name](...args);
                    accepted.push(name);
                } catch {}
            };
            for (const [name, properties] of [
                ["getTitle", {}],
                ["getPanel", {}],
                ["setTitle", { title: "Changed" }],
                ["setPanel", { panel: "/panel.html?changed" }],
                ["setIcon", { path: null }],
            ]) {
                await check(name, { ...properties, tabID: tabId });
                await check(name, properties, { tabId });
            }
            await check("setPanel", { panel: 42 });
            await check("setPanel", { panel: { toJSON: () => "/panel.html?wrong" } });
            await check("setTitle", { tabId: { toJSON: () => null }, title: "Changed" });
            await check("isOpen");
            await check("isOpen", { tabId });
            await check("isOpen", { windowId: "1" });
            await check("isOpen", { windowId: Number.MAX_SAFE_INTEGER + 1 });
            send({ result: [accepted, await api.getTitle({}), new URL(await api.getPanel({})).search] });
        } else if (event.data === "window") {
            await api.setTitle({ windowId, title: "Window" });
            await api.setPanel({ windowId: browser.windows.WINDOW_ID_CURRENT, panel: "/panel.html?window" });
            const panel = new URL(await api.getPanel({ tabId })).search;
            send({
                result: [
                    await api.getTitle({ windowId }),
                    await api.getTitle({ tabId }),
                    await api.getTitle({}),
                    panel,
                ],
            });
        } else if (event.data === "clear window") {
            await api.setTitle({ windowId, title: null });
            await api.setPanel({ windowId, panel: null });
            send({ result: [await api.getTitle({ tabId }), new URL(await api.getPanel({ windowId })).search] });
        } else if (event.data === "background") {
            command = undefined;
            send({ result: await browser.runtime.sendMessage("background") });
        } else if (event.data === "navigate") {
            const loaded = url =>
                new Promise(resolve => {
                    const listener = (id, change, tab) => {
                        if (tab.url !== url || change.status !== "complete") return;
                        browser.tabs.onUpdated.removeListener(listener);
                        resolve();
                    };
                    browser.tabs.onUpdated.addListener(listener);
                });
            const first = browser.runtime.getURL("war/other.html?first");
            const ready = loaded(first);
            const { id } = await browser.tabs.create({ url: first, active: false });
            await ready;
            await api.setTitle({ tabId: id, title: "Override" });
            await api.setPanel({ tabId: id, panel: "other.html?tab" });
            const url = browser.runtime.getURL("war/other.html?second");
            const done = loaded(url);
            await browser.tabs.update(id, { url });
            await done;
            const title = await api.getTitle({ tabId: id });
            const panel = new URL(await api.getPanel({ tabId: id })).search;
            await browser.tabs.remove(id);
            send({ result: [title, panel] });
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
document.addEventListener("click", async () => {
    try {
        const permission = { permissions: ["sidePanel"] };
        const granted = await browser.permissions.request(permission);
        const panel = browser.sidePanel;
        await panel.setOptions({ path: "panel.html?optional" });
        const path = (await panel.getOptions({})).path;
        const removed = await browser.permissions.remove(permission);
        send({
            result: [
                granted,
                path,
                removed,
                typeof browser.sidePanel,
                await rejection(panel.getOptions({})),
                new URL(await api.getPanel({})).search,
                await api.getTitle({}),
            ],
        });
    } catch (error) {
        send({ result: error.message });
    }
});
send({ ready: true });
