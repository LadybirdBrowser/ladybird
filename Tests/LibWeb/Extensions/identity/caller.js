const channel = new BroadcastChannel("identity");
const launch = (url, interactive = true) =>
    browser.identity.launchWebAuthFlow({ url, interactive }).catch(error => error.message);

if (window === top) {
    channel.onmessage = async ({ data }) => {
        if (data === "close") window.close();
        else channel.postMessage({ result: await launch(data) });
    };
    browser.tabs.getCurrent().then(tab => channel.postMessage({ opened: true, tabId: tab?.id }));
} else {
    channel.onmessage = ({ data }) => parent.postMessage(data, "*");
    let tabId;
    addEventListener("message", async ({ data }) => {
        if (data.background) {
            const result = await browser.runtime.sendMessage(data.background).catch(error => error.message);
            parent.postMessage({ result }, "*");
        } else if (data.embedded) {
            parent.postMessage({ result: await launch(data.embedded, data.interactive) }, "*");
        } else if (data === "options") {
            await browser.runtime.openOptionsPage();
        } else if (data.remove !== undefined) {
            const removed = id => {
                if (id !== data.remove) return;
                browser.tabs.onRemoved.removeListener(removed);
                parent.postMessage({ closed: id }, "*");
            };
            browser.tabs.onRemoved.addListener(removed);
            await browser.tabs.remove(data.remove);
        } else if (data.wait) {
            const loaded = (id, change, tab) => {
                if (change.status !== "complete" || tab.url !== data.wait) return;
                browser.tabs.onUpdated.removeListener(loaded);
                tabId = id;
                parent.postMessage({ loaded: true }, "*");
            };
            browser.tabs.onUpdated.addListener(loaded);
            channel.postMessage(data.wait);
        } else if (data === "continue") {
            if (!(await browser.tabs.query({})).some(tab => tab.id === tabId)) {
                parent.postMessage({ finished: false }, "*");
                return;
            }
            const removed = id => {
                if (id !== tabId) return;
                browser.tabs.onRemoved.removeListener(removed);
                parent.postMessage({ finished: true }, "*");
            };
            browser.tabs.onRemoved.addListener(removed);
            browser.tabs.executeScript(tabId, { code: "document.querySelector('button').click()" }).catch(() => {});
        } else {
            channel.postMessage(data);
        }
    });
    parent.postMessage({ ready: true }, "*");
}
