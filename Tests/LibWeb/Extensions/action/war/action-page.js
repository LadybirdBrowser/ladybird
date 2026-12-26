// Runs the commands of the test that framed this page with the action API, in the tab of the test, and answers each
// with its lines.
const describe = async promise => {
    try {
        return JSON.stringify(await promise);
    } catch (error) {
        return `error: ${error.message}`;
    }
};

const rejected = async operation => {
    try {
        await operation();
        return false;
    } catch {
        return true;
    }
};

const commands = {
    async values(tabId) {
        const lines = [];
        const enabled = async () => `${await browser.action.isEnabled()}, ${await browser.action.isEnabled(tabId)}`;
        lines.push(`default enabled: ${await enabled()}`);
        await browser.action.enable(tabId);
        lines.push(`enabled for this tab: ${await enabled()}`);
        await browser.action.enable();
        lines.push(`invalid disable rejected: ${await rejected(() => browser.action.disable({}))}`);
        lines.push(`title: ${await describe(browser.action.getTitle({}))}`);
        if (browser.pageAction) {
            await browser.pageAction.show(tabId);
            const title = await browser.pageAction.getTitle({ tabId });
            lines.push(`page title: ${title}, shown: ${await browser.pageAction.isShown({ tabId })}`);
        }
        await browser.action.setTitle({ title: "Global" });
        await browser.action.setTitle({ title: "Tab", tabId });
        lines.push(`invalid tab: ${await describe(browser.action.setTitle({ title: "Invalid", tabId: NaN }))}`);
        lines.push(
            `invalid window: ${await describe(browser.action.setTitle({ title: "Invalid", windowId: Infinity }))}`
        );
        lines.push(`missing title: ${await describe(browser.action.setTitle({ tabId }))}`);
        lines.push(`title of the tab: ${await describe(browser.action.getTitle({ tabId }))}`);
        lines.push(`global title: ${await describe(browser.action.getTitle({}))}`);
        await browser.action.setBadgeText({ text: "7", tabId });
        await browser.action.setBadgeBackgroundColor({ color: "#ff0000", tabId });
        await browser.action.setBadgeTextColor({ color: [1, 2, 3, 255], tabId });
        lines.push(`missing background: ${await describe(browser.action.setBadgeBackgroundColor({ tabId }))}`);
        lines.push(`missing text color: ${await describe(browser.action.setBadgeTextColor({ tabId }))}`);
        lines.push(`missing popup: ${await describe(browser.action.setPopup({ tabId }))}`);
        lines.push(`badge: ${await describe(browser.action.getBadgeText({ tabId }))}`);
        lines.push(
            `badge colors: ${await describe(browser.action.getBadgeBackgroundColor({ tabId }))}, ${await describe(browser.action.getBadgeTextColor({ tabId }))}`
        );
        lines.push(`not a color: ${await describe(browser.action.setBadgeBackgroundColor({ color: "nope" }))}`);
        lines.push(`user settings: ${await describe(browser.action.getUserSettings())}`);
        await browser.action.disable(tabId);
        lines.push(
            `enabled: ${await describe(browser.action.isEnabled(tabId))}, ${await describe(browser.action.isEnabled({}))}`
        );
        return lines;
    },
    async "invalid changes"(tabId) {
        const action = browser.action;
        const lines = [];
        await action.setTitle({ title: "Keep" });
        await action.setBadgeText({ text: "123" });
        await action.setPopup({ popup: "" });
        // A misspelt tab ID must not change the default button for every tab.
        for (const [name, properties] of [
            ["setTitle", { title: "Changed" }],
            ["setPopup", { popup: "action-page.html" }],
            ["setBadgeText", { text: "456" }],
            ["setBadgeBackgroundColor", { color: "red" }],
            ["setBadgeTextColor", { color: "green" }],
            ["setIcon", { path: "icon.png" }],
        ]) {
            const typo = await rejected(() => action[name]({ ...properties, tabID: tabId }));
            const extra = await rejected(() => action[name](properties, { tabId }));
            lines.push(`${name} rejected typo: ${typo}, extra argument: ${extra}`);
        }
        // A tab or window ID can disappear in JSON and apply an edit to the default button.
        const missing = { toJSON: () => undefined };
        const empty = { toJSON: () => null };
        const tab = await rejected(() => action.setTitle({ tabId: missing, title: "Wrong tab" }));
        const badge = await rejected(() => action.setBadgeText({ windowId: empty, text: "Wrong window" }));
        const disable = await rejected(() => action.disable(empty));
        lines.push(`invalid IDs: tab ${tab}, window ${badge}, disable ${disable}, enabled ${await action.isEnabled()}`);
        const title = await rejected(() => action.setTitle({ title: empty }));
        const text = await rejected(() => action.setBadgeText({ text: missing }));
        const popup = await rejected(() => action.setPopup({ popup: { toJSON: () => "/war/action-page.html" } }));
        lines.push(`invalid values: title ${title}, text ${text}, popup ${popup}`);
        lines.push(
            `unchanged: ${await action.getTitle({})}, ${await action.getBadgeText({})}, popup ${JSON.stringify(await action.getPopup({}))}`
        );
        const color = [10, 20, 30, 255];
        color.toJSON = () => null;
        await action.setBadgeBackgroundColor({ color });
        const opaque = { toJSON: () => 255 };
        const invalid = await rejected(() => action.setBadgeBackgroundColor({ color: [0, 0, 0, opaque] }));
        lines.push(`invalid component: ${invalid}, kept color: ${await action.getBadgeBackgroundColor({})}`);
        lines.push(`invalid icon: ${await rejected(() => action.setIcon([]))}`);
        lines.push(`extra tab to disable: ${await rejected(() => action.disable(tabId, tabId))}`);
        lines.push(`extra tab to enable: ${await rejected(() => chrome.action.enable(tabId, tabId))}`);
        lines.push(
            `setTitle extra argument before callback: ${await rejected(() => chrome.action.setTitle({ title: "Wrong" }, null, () => {}))}`
        );
        lines.push(
            `setIcon extra argument before callback: ${await rejected(() => chrome.action.setIcon({ path: "icon.png" }, null, () => {}))}`
        );
        return lines;
    },
    async "invalid queries"(tabId) {
        const action = browser.action;
        const lines = [];
        for (const name of ["getTitle", "getPopup", "getBadgeText", "getBadgeBackgroundColor", "getBadgeTextColor"]) {
            const typo = await rejected(() => action[name]({ tabID: tabId }));
            const extra = await rejected(() => action[name]({}, { tabId }));
            const missing = await rejected(() => action[name]());
            lines.push(`${name} rejected typo: ${typo}, extra argument: ${extra}, missing details: ${missing}`);
        }
        const missing = { toJSON: () => undefined };
        const getter = await rejected(() => action.getTitle({ tabId: missing }));
        const enabled = await rejected(() => action.isEnabled({ windowId: missing }));
        lines.push(`invalid query IDs: tab ${getter}, window ${enabled}`);
        lines.push(`invalid target: ${await rejected(() => action.isEnabled({ tabID: tabId }))}`);
        lines.push(`target for user settings: ${await rejected(() => chrome.action.getUserSettings({ tabId }))}`);
        lines.push(
            `getTitle extra argument before callback: ${await rejected(() => chrome.action.getTitle({}, null, () => {}))}`
        );
        lines.push(
            `getUserSettings extra argument before callback: ${await rejected(() => chrome.action.getUserSettings(null, () => {}))}`
        );
        return lines;
    },
    async "array iterator"() {
        const iterator = Array.prototype[Symbol.iterator];
        let operation;
        try {
            delete Array.prototype[Symbol.iterator];
            operation = browser.action.setTitle({ title: "Without an iterator" });
        } finally {
            Array.prototype[Symbol.iterator] = iterator;
        }
        return [`setTitle without an array iterator: ${await describe(operation)}`];
    },
    async enable(tabId) {
        await browser.action.enable(tabId);
        return [];
    },
    async "badge color"(tabId) {
        const lines = [];
        for (const color of ["rgb(255 0 0)", "rgba(0, 0, 255, 0.5)", "transparent", "nope"]) {
            const set = await describe(browser.action.setBadgeBackgroundColor({ color, tabId }));
            lines.push(`${color}: ${set}, ${await describe(browser.action.getBadgeBackgroundColor({ tabId }))}`);
        }
        return lines;
    },
    async "image data icon"(tabId) {
        const imageData = new ImageData(
            new Uint8ClampedArray([0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255]),
            2,
            2
        );
        return [`set: ${await describe(browser.action.setIcon({ imageData, tabId }))}`];
    },
    async "large icon"(tabId) {
        const imageData = new ImageData(200, 100);
        imageData.data.fill(255);
        return [`set: ${await describe(browser.action.setIcon({ imageData, tabId }))}`];
    },
    async "reset icon"(tabId) {
        return [
            `null: ${await describe(browser.action.setIcon({ imageData: null, tabId }))}`,
            `empty: ${await describe(browser.action.setIcon({ tabId }))}`,
        ];
    },
    async "path icon"(tabId) {
        return [
            `set: ${await describe(browser.action.setIcon({ path: { 16: "icon.png" }, tabId }))}`,
            `outside: ${await describe(browser.action.setIcon({ path: "https://example.com/icon.png", tabId }))}`,
        ];
    },
    async "data URL icon"(tabId) {
        const svg =
            '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#123456"/></svg>';
        const path = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
        return [
            `data URL: ${await describe(browser.action.setIcon({ path, tabId }))}`,
            `non-image data URL: ${await describe(browser.action.setIcon({ path: "data:text/plain,icon", tabId }))}`,
        ];
    },
    async "svg icon"(tabId) {
        return [`set: ${await describe(browser.action.setIcon({ path: "icon.svg", tabId }))}`];
    },
    // The options page opens in a tab once, however many times it is asked for.
    // A second call shows the tab of the options page that the first one opened.
    // Once that tab shows about:blank, a call loads the options page in it again.
    async options() {
        const channel = new BroadcastChannel("options");
        let loaded;
        const nextLoad = () => new Promise(resolve => (loaded = resolve));
        channel.onmessage = event => loaded(event.data);
        let load = nextLoad();
        // NB: Two calls in a row open one tab, also before the first tab loaded the page.
        await Promise.all([browser.runtime.openOptionsPage(), browser.runtime.openOptionsPage()]);
        const tabId = await load;
        await browser.runtime.openOptionsPage();
        const isOptionsPage = view => view.location.pathname === "/war/options.html";
        const lines = [`options tabs: ${browser.extension.getViews({ type: "tab" }).filter(isOptionsPage).length}`];
        // NB: The tab may still tell of the load of the options page, whose URL the extension sees, unlike about:blank.
        const blank = new Promise(resolve => {
            const listener = (id, changeInfo, tab) => {
                if (id !== tabId || tab.status !== "complete" || tab.url !== undefined) return;
                browser.tabs.onUpdated.removeListener(listener);
                resolve();
            };
            browser.tabs.onUpdated.addListener(listener);
        });
        await browser.tabs.update(tabId, { url: "about:blank" });
        await blank;
        load = nextLoad();
        try {
            await browser.runtime.openOptionsPage({ tabId });
            lines.push("opened options with an unexpected argument");
        } catch (error) {
            lines.push(`unexpected options argument: ${error.name}`);
        }
        await browser.runtime.openOptionsPage(null);
        lines.push(`options page again in its tab: ${(await load) === tabId}`);
        lines.push(`options tabs: ${browser.extension.getViews({ type: "tab" }).filter(isOptionsPage).length}`);
        channel.close();
        await browser.tabs.remove(tabId);
        return lines;
    },
    async listen(tabId) {
        browser.action.onUserSettingsChanged.addListener(details => (details.isOnToolbar = "edited"));
        chrome.action.onUserSettingsChanged.addListener(async details => {
            const settings = await browser.action.getUserSettings();
            parent.postMessage({ details, settings }, "*");
        });
        const request = () => describe(browser.permissions.request({ permissions: ["cookies"] }));
        let first = true;
        browser.action.onClicked.addListener(async (tab, info) => {
            const clicked = `tab ${tab.id === tabId}, button ${info.button}, modifiers ${JSON.stringify(info.modifiers)}`;
            if (first) {
                first = false;
                const results = await Promise.all([request(), request()]);
                parent.postMessage({ clicked, permission: results.join(", ") }, "*");
            } else {
                await new Promise(resolve => setTimeout(resolve, 0));
                parent.postMessage({ clicked, permission: await request() }, "*");
            }
        });
        return [`without a click: ${await request()}`];
    },
    async "window values"(tabId) {
        const { windowId } = await browser.tabs.get(tabId);
        const action = browser.action;
        const error = await describe(action.setTitle({ windowId, title: "Window" }));
        if (error) return [error];
        await action.setBadgeText({ windowId, text: "9" });
        await action.setPopup({ windowId, popup: "/war/action-page.html?window" });
        const lines = [
            `window title: ${await describe(action.getTitle({ windowId: browser.windows.WINDOW_ID_CURRENT }))}`,
            `tab overrides window: ${await describe(action.getTitle({ tabId }))}`,
            `global unchanged: ${await describe(action.getTitle({}))}`,
            `both IDs: ${await describe(action.getBadgeText({ windowId, tabId }))}`,
        ];
        await action.setTitle({ tabId, title: null });
        await action.setBadgeText({ tabId, text: null });
        lines.push(`window badge in tab: ${await describe(action.getBadgeText({ tabId }))}`);
        return lines;
    },
    async "reset window"(tabId) {
        const windowId = browser.windows.WINDOW_ID_CURRENT;
        const action = browser.action;
        const error = await describe(action.setTitle({ windowId, title: null }));
        if (error) return [error];
        await action.setBadgeText({ windowId, text: null });
        await action.setPopup({ windowId, popup: null });
        return [`tab after clearing window: ${await describe(action.getTitle({ tabId }))}`];
    },
    async popup(tabId) {
        const lines = [`popup: ${await describe(browser.action.getPopup({ tabId }))}`];
        await browser.action.setPopup({ popup: "action-page.html?relative#test", tabId });
        lines.push(`relative popup: ${await describe(browser.action.getPopup({ tabId }))}`);
        await browser.action.setPopup({ popup: browser.runtime.getURL("war/action-page.html?popup"), tabId });
        lines.push(`popup of the tab: ${await describe(browser.action.getPopup({ tabId }))}`);
        lines.push(`global popup: ${await describe(browser.action.getPopup({}))}`);
        lines.push(`outside popup: ${await describe(browser.action.setPopup({ popup: "https://example.com/" }))}`);
        lines.push(`missing tab: ${await describe(browser.action.setPopup({ popup: "", tabId: 1e9 }))}`);
        lines.push(`missing window: ${await describe(browser.action.getPopup({ windowId: 1e9 }))}`);
        return lines.map(line => line.replaceAll(location.origin, "<base>"));
    },
    async "no popup"(tabId) {
        await browser.action.setPopup({ popup: "", tabId });
        return [`popup: ${await describe(browser.action.getPopup({ tabId }))}`];
    },
    // A tab that the extension set a popup for forgets it as it navigates to another document.
    async "other tab"() {
        // NB: The listener is there before the tab can load, and waits for the document of the URL to load.
        const loaded = url =>
            new Promise(resolve => {
                const listener = (id, change, tab) => {
                    if (tab.url !== url || change.status !== "complete") return;
                    browser.tabs.onUpdated.removeListener(listener);
                    resolve();
                };
                browser.tabs.onUpdated.addListener(listener);
            });
        const firstUrl = browser.runtime.getURL("war/action-page.html?first");
        const first = loaded(firstUrl);
        const tab = await browser.tabs.create({ url: firstUrl, active: false });
        await first;
        await browser.action.setPopup({ popup: "?other", tabId: tab.id });
        const lines = [`other tab: ${await describe(browser.action.getPopup({ tabId: tab.id }))}`];
        const navigatedUrl = browser.runtime.getURL("war/action-page.html?navigated");
        const navigated = loaded(navigatedUrl);
        await browser.tabs.update(tab.id, { url: navigatedUrl });
        await navigated;
        lines.push(`after navigation: ${await describe(browser.action.getPopup({ tabId: tab.id }))}`);
        await browser.tabs.remove(tab.id);
        lines.push(
            `after close: ${(await describe(browser.action.getPopup({ tabId: tab.id }))).replace(tab.id, "<id>")}`
        );
        return lines.map(line => line.replaceAll(location.origin, "<base>"));
    },
};

if (location.search === "?after-click") {
    describe(browser.permissions.request({ permissions: ["cookies"] })).then(result =>
        parent.postMessage({ otherDocument: result }, "*")
    );
} else if (location.search === "") {
    addEventListener("message", async event => {
        const tab = await browser.tabs.getCurrent();
        const lines = await commands[event.data](tab.id);
        parent.postMessage({ command: event.data, lines }, "*");
    });
    parent.postMessage({ ready: true }, "*");
}
