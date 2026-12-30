addEventListener("message", async ({ data: { url, ids } }) => {
    const { tabs, webRequest } = browser;
    const [first, second] = ids;
    let result;
    try {
        for (const id of ids) {
            const loaded = new Promise(resolve => {
                tabs.onUpdated.addListener(function listener(tabId, change, tab) {
                    if (tabId !== id || tab.url !== url || change.status !== "complete") return;
                    tabs.onUpdated.removeListener(listener);
                    resolve();
                });
            });
            await tabs.update(id, { url });
            await loaded;
        }
        // The reload can't finish until the extension's discard of both tabs settles.
        webRequest.onBeforeRequest.addListener(
            async () => {
                await tabs.discard(ids);
                result = `discarded: ${(await tabs.get(first)).discarded},${(await tabs.get(second)).discarded}`;
            },
            { urls: [`http://${new URL(url).hostname}/*`], types: ["sub_frame"], tabId: first },
            ["blocking"]
        );
        await tabs.executeScript(first, {
            code: `new Promise(resolve => {
                const frame = document.querySelector("iframe");
                frame.onload = () => resolve(true);
                frame.contentWindow.location.reload();
            })`,
        });
    } catch (error) {
        result = error.message;
    } finally {
        await tabs.remove(ids);
        parent.postMessage(result, "*");
    }
});
