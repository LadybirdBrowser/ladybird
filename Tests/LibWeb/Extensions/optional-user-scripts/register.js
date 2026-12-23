const report = text => parent.postMessage(text, "*");
const permission = { permissions: ["userScripts"] };
const script = { id: "one", matches: ["<all_urls>"], js: [{ code: "void 0" }] };

async function rejected(name, call) {
    try {
        await call();
        report("accepted " + name);
    } catch {
        report("rejected " + name);
    }
}

addEventListener("click", async () => {
    try {
        await browser.permissions.request(permission);
        const api = chrome.userScripts;
        report([typeof api.update, typeof api.execute].join(" "));
        await api.configureWorld({ messaging: true });
        await api.unregister();
        await api.register([script, { ...script, id: "two", js: [{ file: "page.js" }, { code: "void 1" }] }]);
        const [two] = await browser.userScripts.getScripts({ ids: ["two", "unknown"] });
        report([two.id, two.world, two.runAt, two.allFrames, two.js[0].file, two.js[1].code].join(" "));
        report("empty filter " + (await api.getScripts({ ids: [] })).length);
        await rejected("world", () => api.configureWorld({ worldId: "" }));
        for (const [name, change] of Object.entries({
            duplicate: { id: "one" },
            empty: { id: "" },
            reserved: { id: "_two" },
            badPattern: { matches: ["bad"] },
            emptyJS: { js: [] },
            ambiguous: { js: [{ code: "", file: "page.js" }] },
            missing: { js: [{ file: "missing.js" }] },
            named: { worldId: "other" },
        })) {
            await rejected(name, () =>
                api.register([
                    { ...script, id: name },
                    { ...script, id: "new", ...change },
                ])
            );
        }
        await rejected("unknown", () => api.unregister({ ids: ["one", "missing"] }));
        const list = async () =>
            report(
                "scripts " +
                    (await api.getScripts())
                        .map(entry => entry.id)
                        .sort()
                        .join(",")
            );
        await list();
        await api.unregister({ ids: ["one"] });
        await list();
        await api.unregister();
        report("remaining " + (await api.getScripts()).length);
        await browser.permissions.remove(permission);
        await rejected("retained method", () => api.register([script]));
    } catch (error) {
        report("error " + error);
    } finally {
        report("done");
    }
});
report("ready");
