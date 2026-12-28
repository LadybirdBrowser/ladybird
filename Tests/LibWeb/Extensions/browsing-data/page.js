addEventListener("message", async ({ data: command }) => {
    const { browsingData } = browser;
    const lines = [];
    if (!browsingData) {
        lines.push("missing browsingData");
    } else if (command.cacheTab) {
        const ready = new Promise(resolve => {
            const listener = () => {
                browser.runtime.onMessage.removeListener(listener);
                resolve();
            };
            browser.runtime.onMessage.addListener(listener);
        });
        const url = command.website ?? browser.runtime.getURL(command.disk ? "cache.html?disk" : "cache.html");
        await browser.tabs.update(command.cacheTab, { url });
        await ready;
    } else if (command.fetch) {
        if ((await browser.runtime.sendMessage(command.fetch)) !== "cacheable") lines.push("failed to fetch");
    } else if (command.closeTab) {
        await browser.tabs.remove(command.closeTab);
    } else if (command.closeWhileClearing) {
        const { tabs } = browser;
        const tab = await tabs.create({ url: command.closeWhileClearing, active: false });
        await new Promise(resolve => {
            const listener = (id, info) => {
                if (id !== tab.id || info.status !== "complete") return;
                tabs.onUpdated.removeListener(listener);
                resolve();
            };
            tabs.onUpdated.addListener(listener);
            tabs.get(tab.id).then(info => listener(tab.id, info));
        });
        // The last client of this site's RequestServer disconnects as the tab closes.
        // Keep clearing while the last client disconnects and the idle timer fires.
        const closing = tabs.remove(tab.id);
        const errors = [];
        for (let i = 0; i < 32; ++i) await browsingData.removeCache({}).catch(error => errors.push(error.message));
        await closing;
        lines.push(`clear while closing a tab: ${errors.join(", ") || "ok"}`);
    } else if (command.call) {
        try {
            await browsingData[command.call](...command.args);
            parent.postMessage({ result: "resolved" }, "*");
        } catch (error) {
            parent.postMessage({ result: "rejected" }, "*");
        }
        return;
    } else if (command === "filtered") {
        const refuse = async (...args) => {
            try {
                await browsingData.removeCache(...args);
                lines.push(`unexpectedly cleared cache with ${JSON.stringify(args)}`);
            } catch {}
        };
        await refuse();
        await refuse(null);
        await refuse("cache");
        await refuse({}, {});
        await refuse({ typo: true });
        await refuse({ since: NaN });
        await refuse({ hostnames: Symbol() });
        await refuse({ originTypes: { unprotectedWeb: () => false } });
        await refuse({ since: -1 });
        await refuse({ since: "0" });
        await refuse({ since: Date.now() });
        await refuse({ hostnames: ["example.org"] });
        await refuse({ originTypes: { protectedWeb: true } });
        await refuse({ cookieStoreId: "firefox-private" });
        await browsingData.removeCache({ hostnames: [] });
        await browsingData.removeCache({ originTypes: {} });
        await browsingData.removeCache({ hostnames: [], originTypes: { unprotectedWeb: true } });
        await browsingData.removeCache({ originTypes: { unprotectedWeb: false } });
        lines.push("checked cache filters");
    } else if (command === "clear") {
        await browsingData.removeCache({});
        lines.push("cleared with a promise");
    } else if (command === "remove") {
        if (!browsingData.remove) lines.push("missing browsingData.remove");
        else {
            await browsingData.remove({}, { cache: true });
            lines.push("cleared with remove");
        }
    } else if (command === "callback") {
        await new Promise(resolve => {
            chrome.browsingData.removeCache({ since: 0 }, () => {
                lines.push(chrome.runtime.lastError?.message ?? "cleared with a callback");
                resolve();
            });
        });
    }
    parent.postMessage({ lines }, "*");
});
parent.postMessage({ ready: true }, "*");
