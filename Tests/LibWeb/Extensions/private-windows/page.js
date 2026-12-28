// Runs the calls that the test which framed this page asks for, and tells it what the extension hears of private tabs.
browser.runtime.onMessage.addListener((message, sender) =>
    parent.postMessage({ content: message, tabId: sender.tab?.id }, "*")
);
browser.webRequest.onBeforeRequest.addListener(
    details => parent.postMessage({ request: { url: details.url, incognito: details.incognito } }, "*"),
    { urls: ["*://*/*private-windows-target*"] }
);
const calls = {
    info: async () => ({
        allowed: await browser.extension.isAllowedIncognitoAccess(),
        inIncognitoContext: browser.extension.inIncognitoContext,
    }),
    get: async tabId => {
        const tab = await browser.tabs.get(tabId);
        return { incognito: tab.incognito, cookieStoreId: tab.cookieStoreId };
    },
    language: tabId => browser.tabs.detectLanguage(tabId),
    queryStore: async ({ cookieStoreId, normalTab, privateTab }) => {
        const tabs = await browser.tabs.query({ cookieStoreId });
        return { normal: tabs.some(tab => tab.id === normalTab), private: tabs.some(tab => tab.id === privateTab) };
    },
    createTab: async properties => {
        const tab = await browser.tabs.create({ active: false, url: "about:blank", ...properties });
        await browser.tabs.remove(tab.id);
        return tab.cookieStoreId;
    },
    windows: async () => (await browser.windows.getAll()).map(window => window.incognito),
    update: async ({ tabId, url }) => (await browser.tabs.update(tabId, { url })).id === tabId,
    stores: async () => (await browser.cookies.getAllCookieStores()).map(store => `${store.id} ${store.incognito}`),
    createWindow: async (properties = { incognito: true }) => {
        const created = await browser.windows.create(properties);
        await browser.windows.remove(created.id);
        return created.incognito;
    },
    titles: async windowId => {
        const window = await browser.windows.get(windowId, { populate: true });
        return [window.title, window.tabs.find(tab => tab.active).title];
    },
    forgetClosedTab: async windowId => {
        const [session] = await browser.sessions.getRecentlyClosed();
        await browser.sessions.forgetClosedTab(windowId, session.tab.sessionId);
    },
    windowOf: async tabId => (await browser.tabs.get(tabId)).windowId,
    actions: async windowId => {
        const changeTitle = async action => {
            await action.setTitle({ windowId, title: "Private" });
            return action.getTitle({ windowId });
        };
        const describe = error => error.message.replace(String(windowId), "<window>");
        return [
            await changeTitle(browser.browserAction).catch(describe),
            await changeTitle(browser.sidebarAction).catch(describe),
            await browser.sidebarAction.isOpen({ windowId }).catch(describe),
        ];
    },
    move: async ({ tabId, windowId }) => (await browser.tabs.move(tabId, { windowId, index: 0 })).length,
    download: async options => {
        const id = await browser.downloads.download({ url: "data:,test", ...options });
        const [item] = await browser.downloads.search({ id });
        await browser.downloads.erase({ id });
        return [item.incognito, item.cookieStoreId];
    },
    blank: async tabId => {
        const blank = new Promise(resolve => {
            const listener = (id, change, tab) => {
                if (id !== tabId || tab.url !== "about:blank" || tab.status !== "complete") return;
                browser.tabs.onUpdated.removeListener(listener);
                resolve();
            };
            browser.tabs.onUpdated.addListener(listener);
        });
        await browser.tabs.update(tabId, { url: "about:blank" });
        await blank;
        return true;
    },
    openOptionsPage: async () => (await browser.runtime.openOptionsPage()) === undefined,
    remove: async tabId => (await browser.tabs.remove(tabId)) === undefined,
};
addEventListener("message", async event => {
    const { id, call, argument } = event.data;
    try {
        parent.postMessage({ id, result: await calls[call](argument) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
