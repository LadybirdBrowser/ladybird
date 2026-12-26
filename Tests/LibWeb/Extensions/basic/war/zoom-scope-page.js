addEventListener("message", async ({ data: { first, second } }) => {
    const { tabs } = browser;
    const lines = [];
    const navigate = async (id, url, sameDocument = false) => {
        const loaded = new Promise(resolve => {
            const listener = (tabId, change, tab) => {
                if (tabId !== id || tab.url !== url) return;
                if (sameDocument ? !change.url : change.status !== "complete") return;
                tabs.onUpdated.removeListener(listener);
                resolve();
            };
            tabs.onUpdated.addListener(listener);
        });
        await tabs.update(id, { url });
        await loaded;
    };
    const newTab = async () => (await tabs.create({ active: false, url: "about:blank" })).id;
    const a = await newTab();
    const b = await newTab();
    const snapshot = async label => {
        const read = async id => `${await tabs.getZoom(id)} ${(await tabs.getZoomSettings(id)).scope}`;
        lines.push(`${label}: ${await read(a)}, ${await read(b)}`);
    };
    const events = [];
    tabs.onZoomChange.addListener(({ tabId, newZoomFactor, zoomSettings }) => {
        if (tabId === a) events.push(`${newZoomFactor} ${zoomSettings.scope}`);
    });
    try {
        await Promise.all([navigate(a, first), navigate(b, first)]);
        await tabs.setZoom(b, 1.25);
        await snapshot("shared");
        events.length = 0;
        await tabs.setZoomSettings(a, { mode: "automatic", scope: "per-tab" });
        await tabs.setZoom(a, 1.5);
        await snapshot("independent");
        lines.push(`changes: ${events.join(", ")}`);
        await tabs.setZoom(b, 1.75);
        await snapshot("site changed");
        await tabs.setZoom(a, 0);
        await snapshot("reset");
        await tabs.setZoomSettings(a, {});
        await snapshot("shared again");
        await tabs.setZoomSettings(a, { scope: "per-tab" });
        await tabs.setZoom(a, 2);
        await navigate(a, first + "#fragment", true);
        await snapshot("same document");
        await navigate(a, second);
        await snapshot("new document");
    } catch (error) {
        lines.push(error.message);
    } finally {
        await tabs.setZoom(b, 0);
        await tabs.remove([a, b]);
    }
    parent.postMessage(lines, "*");
});
