addEventListener("message", async ({ data: { page, icon } }) => {
    const { tabs } = browser;
    const lines = [];
    const icons = new Map();
    const waiting = new Map();
    tabs.onUpdated.addListener(
        (id, info, tab) => {
            if (!("favIconUrl" in info)) return;
            icons.set(id, [info.favIconUrl, tab.favIconUrl]);
            waiting.get(id)?.();
        },
        { properties: ["favIconUrl"] }
    );
    for (const [label, url] of [
        ["new tab", undefined],
        ["website", page],
    ]) {
        const { id } = await tabs.create({ url, active: false });
        try {
            if (!icons.has(id)) await new Promise(resolve => waiting.set(id, resolve));
            const [changed, updated] = icons.get(id);
            const current = await tabs.get(id);
            lines.push(
                `${label}: same icon in change, tab and get: ${changed === updated && changed === current.favIconUrl}`
            );
            if (url) lines.push(`website URL preserved: ${changed === icon}`);
            // A sidebar such as Tab Center Reborn loads favIconUrl into an image.
            const image = new Image();
            const decoded = new Promise(resolve => {
                image.onload = () => resolve(image.naturalWidth > 0 && image.naturalHeight > 0);
                image.onerror = () => resolve(false);
            });
            image.src = current.favIconUrl;
            lines.push(`${label}: extension can display icon: ${await decoded}`);

            const complete = new Promise(resolve => {
                const listener = (tabId, change, tab) => {
                    if (tabId !== id || change.status !== "complete" || tab.url !== "about:blank") return;
                    tabs.onUpdated.removeListener(listener);
                    resolve();
                };
                tabs.onUpdated.addListener(listener);
            });
            await tabs.update(id, { url: "about:blank" });
            await complete;
            const [cleared, iconAfterNavigation] = icons.get(id);
            lines.push(
                `${label}: change reports removed icon: ${cleared === null && iconAfterNavigation === undefined}`
            );
            lines.push(`${label}: no icon after navigation: ${!("favIconUrl" in (await tabs.get(id)))}`);
        } finally {
            await tabs.remove(id);
        }
    }
    parent.postMessage(lines, "*");
});
