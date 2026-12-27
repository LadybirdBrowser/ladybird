(async () => {
    const expected = browser.runtime.getURL("tab.html?source=new#start");
    const completed = new Map();
    const waiting = new Map();
    browser.tabs.onUpdated.addListener((id, _change, tab) => {
        if (tab.status !== "complete" || !tab.url || tab.url === "about:blank") return;
        if (tab.url === expected && tab.title !== "Extension new tab") return;
        completed.set(id, tab);
        waiting.get(id)?.(tab);
    });
    async function loaded({ id }) {
        try {
            return completed.get(id) ?? (await new Promise(resolve => waiting.set(id, resolve)));
        } finally {
            await browser.tabs.remove(id);
        }
    }
    const lines = [];
    const setting = await browser.browserSettings.newTabPageOverride.get({});
    lines.push(`new tab URL in manifest: ${browser.runtime.getManifest().chrome_url_overrides.newtab === expected}`);
    lines.push(`new tab setting: ${setting.value === expected}, ${setting.levelOfControl}`);
    for (let i = 0; i < 2; ++i) {
        const tab = await loaded(await browser.tabs.create({ active: i === 0 }));
        lines.push(`tab ${i + 1}: ${tab.url === expected ? tab.title : tab.url}`);
    }
    const explicit = await loaded(await browser.tabs.create({ url: "explicit.html" }));
    lines.push(`relative tab URL: ${explicit.url === browser.runtime.getURL("war/explicit.html")}`);
    const blank = await browser.tabs.create({ url: "about:blank", active: false });
    const updated = await loaded(await browser.tabs.update(blank.id, { url: "./explicit.html?update" }));
    lines.push(`relative update URL: ${updated.url === browser.runtime.getURL("war/explicit.html?update")}`);
    const created = await browser.windows.create({});
    const first = await loaded(created.tabs[0]);
    lines.push(`new window: ${first.url === expected ? first.title : first.url}`);
    const withURL = await browser.windows.create({ url: "explicit.html" });
    const explicitTab = await loaded(withURL.tabs[0]);
    lines.push(`relative window URL: ${explicitTab.url === browser.runtime.getURL("war/explicit.html")}`);
    const other = await new Promise(resolve => {
        addEventListener("message", event => {
            if (event.source === parent && event.data.tabId) resolve(event.data.tabId);
        });
        parent.postMessage({ ready: true }, "*");
    });
    const tab = await loaded({ id: other });
    lines.push(`other extension's window: ${tab.url === expected ? tab.title : tab.url}`);
    parent.postMessage(lines, "*");
})().catch(error => parent.postMessage([String(error)], "*"));
