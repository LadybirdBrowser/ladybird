addEventListener("message", async ({ data: url }) => {
    const { tabs } = browser;
    const lines = [];
    const ownTabs = [];
    const requests = [];
    browser.webRequest.onBeforeRequest.addListener(details => requests.push(details.url), {
        urls: [`http://${new URL(url).hostname}/*`],
        types: ["main_frame"],
    });
    const changes = [];
    tabs.onUpdated.addListener((id, info, tab) => changes.push({ id, discarded: info.discarded, tab: tab.discarded }), {
        properties: ["discarded"],
    });
    const created = new Promise(resolve => {
        tabs.onCreated.addListener(tab => {
            if (tab.url === url) resolve(tab);
        });
    });
    const create = async options => {
        const tab = await tabs.create({ url, discarded: true, ...options });
        ownTabs.push(tab.id);
        return tab;
    };
    const whenLoaded = id =>
        new Promise(resolve => {
            const listener = (tabId, change, tab) => {
                if (tabId !== id || change.status !== "complete") return;
                tabs.onUpdated.removeListener(listener);
                resolve(tab);
            };
            tabs.onUpdated.addListener(listener);
        });
    const load = async (id, action) => {
        const loaded = whenLoaded(id);
        await action();
        const tab = await loaded;
        const events = changes.filter(change => change.id === id);
        return `${tab.title}, discarded ${tab.discarded}, events ${events.map(event => event.discarded + "/" + event.tab)}`;
    };

    try {
        const tab = await create({ title: "Saved tab" });
        lines.push(`created: ${tab.title}, discarded ${tab.discarded}, active ${tab.active}, status ${tab.status}`);
        if (!tab.discarded) return;
        const frame = await browser.webNavigation.getFrame({ tabId: tab.id, frameId: 0 });
        lines.push(`frame before first load: ${frame}`);
        const same = other => other.id === tab.id && other.discarded && other.title === tab.title && other.url === url;
        lines.push(`onCreated: ${same(await created)}, get: ${same(await tabs.get(tab.id))}`);
        const contains = async discarded => (await tabs.query({ discarded })).some(other => other.id === tab.id);
        lines.push(`in discarded: ${await contains(true)}, in loaded: ${await contains(false)}`);
        lines.push(`still discarded after muting: ${same(await tabs.update(tab.id, { muted: true }))}`);
        lines.push(`discard again: ${await tabs.discard(tab.id)}`);
        lines.push(`requests before activation: ${requests.length}`);
        lines.push(`activate: ${await load(tab.id, () => tabs.update(tab.id, { active: true }))}`);
        lines.push(`in discarded: ${await contains(true)}, in loaded: ${await contains(false)}`);

        const second = await create({ active: false });
        lines.push(`default title is URL: ${second.title === url}`);
        lines.push(`reload: ${await load(second.id, () => tabs.reload(second.id))}`);
        const third = await create({ url: url + "?unused" });
        lines.push(`replace: ${await load(third.id, () => tabs.update(third.id, { url }))}`);

        const original = await create({});
        const copy = await tabs.duplicate(original.id, { active: false });
        ownTabs.push(copy.id);
        const duplicate = copy.status === "complete" ? copy : await whenLoaded(copy.id);
        const source = await tabs.get(original.id);
        lines.push(
            `duplicate: ${duplicate.title}, discarded ${duplicate.discarded}, original discarded ${source.discarded}`
        );

        // Chrome still accepts the old name for active. An explicit active takes precedence.
        const legacy = await chrome.tabs.create({ url, discarded: true, selected: true, active: false });
        ownTabs.push(legacy.id);
        lines.push(`create with active: ${legacy.discarded}`);
        const kept = await chrome.tabs.update(legacy.id, { active: false, selected: true });
        lines.push(`update with active: ${kept.discarded}`);
        lines.push(`select: ${await load(legacy.id, () => chrome.tabs.update(legacy.id, { selected: true }))}`);
        lines.push(`requests: ${requests.length}, only intended URL: ${requests.every(request => request === url)}`);
    } finally {
        await tabs.remove(ownTabs);
        parent.postMessage(lines, "*");
    }
});
