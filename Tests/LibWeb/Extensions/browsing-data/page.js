addEventListener("message", async ({ data: { call, args } }) => {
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
});
parent.postMessage({ ready: true }, "*");
