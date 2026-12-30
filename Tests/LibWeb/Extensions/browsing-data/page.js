async function remove({ call, args }) {
    const { browsingData } = browser;
    try {
        if (call === "checkExtensionStorage") {
            localStorage.marker = "local";
            sessionStorage.marker = "session";
            try {
                await browsingData.removeLocalStorage({ hostnames: [location.hostname] });
                if (localStorage.marker !== "local" || sessionStorage.marker !== "session")
                    throw new Error("Removed an extension's own data");
            } finally {
                localStorage.removeItem("marker");
                sessionStorage.removeItem("marker");
            }
        } else if (call === "checkFilters") {
            // These values cannot all be sent by postMessage. A filter dropped during serialization
            // would turn an invalid request into an unfiltered deletion.
            const remove = options => browsingData.removeHistory(options);
            const invalid = [
                () => remove({ since: NaN }),
                () => remove({ since: Infinity }),
                () => remove({ hostnames: Symbol() }),
                () => remove({ originTypes: { unprotectedWeb: () => false } }),
                () => remove(Object.create({ since: 500 })),
                () => remove(Object.defineProperty({}, "since", { value: 500 })),
                () => remove(Object.defineProperty({}, "origins", { value: ["https://example.com"] })),
                () => remove(Object.create({ excludeOrigins: ["https://example.com"] })),
                () =>
                    remove({
                        originTypes: Object.assign(Object.create({ extension: true }), { unprotectedWeb: true }),
                    }),
                () => browsingData.remove({}, Object.defineProperty({ history: true }, "passwords", { value: true })),
                () => remove({ toJSON: () => ({}) }),
                () => browsingData.removeHistory({}, null, () => {}),
                () => browsingData.remove({}, { history: true }, null, () => {}),
            ];
            for (const invoke of invalid) {
                try {
                    await invoke();
                } catch {
                    continue;
                }
                throw new Error("Accepted an invalid removal");
            }
            // The history test checks that both pages are still present after these calls.
            Array.prototype.toJSON = function () {
                return this.length === 0 ? undefined : this;
            };
            try {
                await remove({ hostnames: [] });
                Array.prototype.toJSON = () => undefined;
                await browsingData.remove({ hostnames: [] }, { history: true });
            } finally {
                delete Array.prototype.toJSON;
            }
            await new Promise((resolve, reject) => {
                chrome.browsingData.removeHistory({ hostnames: [] }, () => {
                    if (chrome.runtime.lastError) reject(chrome.runtime.lastError);
                    else resolve();
                });
            });
        } else {
            await browsingData[call](...args);
        }
        parent.postMessage({ result: "resolved" }, "*");
    } catch {
        parent.postMessage({ result: "rejected" }, "*");
    }
}

async function runCacheCommand(command) {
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
        // Exercise both the disconnect and the subsequent clear of the now idle site.
        await Promise.all([tabs.remove(tab.id), browsingData.removeCache({})]);
        await browsingData.removeCache({});
        lines.push("clear while closing a tab: ok");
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
    return lines;
}

addEventListener("message", async ({ data }) => {
    if (data.call) return remove(data);
    try {
        parent.postMessage({ lines: await runCacheCommand(data) }, "*");
    } catch (error) {
        parent.postMessage({ lines: [String(error)] }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
