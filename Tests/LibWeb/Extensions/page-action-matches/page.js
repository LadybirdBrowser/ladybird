addEventListener("message", async ({ data: urls }) => {
    const { tabs, pageAction } = browser;
    const existing = (await tabs.query({})).find(tab => tab.url === urls.match);
    if (!existing) return parent.postMessage({ lines: ["Missing initial tab"] }, "*");
    const tabId = existing.id;
    const lines = [];
    const report = async label => lines.push(`${label}: ${await pageAction.isShown({ tabId })}`);
    const navigate = async (url, sameDocument = false) => {
        const loaded = new Promise(resolve => {
            const listener = (id, change, tab) => {
                if (id !== tabId || tab.url !== url) return;
                if (sameDocument ? !change.url : change.status !== "complete") return;
                tabs.onUpdated.removeListener(listener);
                resolve();
            };
            tabs.onUpdated.addListener(listener);
        });
        if (sameDocument)
            await tabs.executeScript(tabId, { code: `history.replaceState(null, "", ${JSON.stringify(url)})` });
        else await tabs.update(tabId, { url });
        await loaded;
    };
    try {
        await report("already open");
        const deferred = await tabs.create({ url: urls.otherMatch, active: false, discarded: true });
        try {
            const shown = await pageAction.isShown({ tabId: deferred.id });
            lines.push(`before first load: shown ${shown}, discarded ${(await tabs.get(deferred.id)).discarded}`);
        } finally {
            await tabs.remove(deferred.id);
        }
        await navigate(urls.excluded, true);
        await report("same document excluded");
        await navigate(urls.match, true);
        await report("same document matches");
        await pageAction.hide(tabId);
        await report("manually hidden");
        await navigate(urls.otherMatch);
        await report("next matching document");
        await navigate(urls.excluded);
        await report("matches both patterns");
        await pageAction.show(tabId);
        await report("manually shown");
        await navigate(urls.outside);
        await report("neither pattern");
        await navigate(urls.match);
        await report("back on matching document");
    } catch (error) {
        lines.push(error.message);
    }
    parent.postMessage({ lines }, "*");
});
parent.postMessage({ ready: true }, "*");
