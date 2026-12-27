(async () => {
    const { windows } = browser;
    const lines = [];
    const check = async (label, method, ...args) => {
        try {
            const result = await windows[method](...args);
            lines.push(`${label}: accepted`);
            if (method === "create") await windows.remove(result.id);
        } catch (error) {
            lines.push(`${label}: ${error.name}`);
        }
    };
    const { id } = await windows.create({ url: "about:blank" }, null);
    try {
        for (const method of ["get", "getCurrent", "getLastFocused", "getAll"]) {
            const ids = method === "get" ? [id] : [];
            await check(`${method} with a misspelled filter`, method, ...ids, { windowType: ["popup"] });
            await check(`${method} with a Map`, method, ...ids, new Map());
            await check(`${method} with extra options`, method, ...ids, {}, { populate: true });
        }
        await check("extra create argument", "create", {}, { incognito: true });
        await check("misspelled url", "create", { urls: ["about:blank"] });
        await check("Map", "create", new Map());
        await check("Chrome option", "create", { setSelfAsOpener: false });
        const opened = await chrome.windows.create({ url: "about:blank", setSelfAsOpener: false });
        lines.push(`opened through chrome.windows: ${opened.tabs.length}`);
        await chrome.windows.remove(opened.id);
        await check("extra update argument", "update", id, {}, { focused: false });
        await check("misspelled state", "update", id, { focused: false, status: "maximized" });
        await check("Set", "update", id, new Set());
        await check("extra remove argument", "remove", id, { confirm: true });
        const kept = await windows.get(id, { populate: true }, null).catch(() => null);
        lines.push(`window kept: ${kept?.tabs?.length === 1}`);
    } finally {
        await windows.remove(id, null).catch(() => {});
    }
    parent.postMessage(lines, "*");
})();
