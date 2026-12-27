(async () => {
    const { tabs } = browser;
    const lines = [];
    const { id } = await tabs.create({ url: "about:blank", active: false }, null);
    const check = async (label, method, ...args) => {
        try {
            const result = await tabs[method](...args);
            if (method === "create" || method === "duplicate") await tabs.remove(result.id);
            lines.push(`${label}: accepted`);
        } catch (error) {
            lines.push(`${label}: ${error.name}`);
        }
    };
    try {
        await check("missing properties", "create");
        await check("null properties", "create", null);
        await check("Map", "create", new Map());
        await check("misspelled active", "create", { activate: false });
        await check("extra create argument", "create", { active: false }, { pinned: true });
        await check("invalid reader mode", "create", { openInReaderMode: "false" });

        await check("selected in the browser namespace", "update", id, { selected: true });
        try {
            await chrome.tabs.update(id, { selected: 1, muted: true });
            lines.push("invalid selected: accepted");
        } catch (error) {
            lines.push(`invalid selected: ${error.name}`);
        }
        await check("missing update", "update", id);
        await check("Date", "update", id, new Date(0));
        await check("misspelled pinned", "update", id, { muted: true, pin: true });
        await check("extra update argument", "update", id, { muted: true }, false);
        lines.push(`still unmuted: ${!(await tabs.get(id)).mutedInfo.muted}`);
        await check("trailing null", "update", id, { muted: true }, null);
        lines.push(`muted: ${(await tabs.get(id)).mutedInfo.muted}`);

        await check("duplicate with null", "duplicate", id, null);
        await check("negative create index", "create", { index: -1 });
        await check("negative duplicate index", "duplicate", id, { index: -1, active: false });
        await check("fractional duplicate index", "duplicate", id, { index: -0.5 });
        await check("unknown duplicate property", "duplicate", id, { pinned: true });
        await check("extra duplicate argument", "duplicate", id, { active: false }, 1);

        await check("missing move properties", "move", id);
        await check("invalid move index", "move", id, { index: -2 });
        await check("move with misspelled window", "move", id, { index: 0, window: 2 });
        await check("extra move argument", "move", id, { index: 0 }, false);
        await check("highlight with misspelled window", "highlight", { tabs: 0, window: 2 });
        await check("extra highlight argument", "highlight", { tabs: 0 }, {});
        await check("highlight with null callback", "highlight", { tabs: 0 }, null);

        await check("extra reload argument", "reload", id, {}, false);
        await check("misspelled bypassCache", "reload", id, { bypasscache: true });
        await check("Map as reload properties", "reload", id, new Map());
        await check("extra zoom argument", "setZoom", id, 1, {});
        await check("extra settings argument", "setZoomSettings", id, {}, false);
        await check("Map as zoom settings", "setZoomSettings", id, new Map());

        await check("get with null callback", "get", id, null);
        await check("query with null callback", "query", {}, null);
        await check("extra getCurrent argument", "getCurrent", {});
        for (const method of ["get", "getZoom", "getZoomSettings", "detectLanguage", "warmup", "goBack", "goForward"])
            await check(`extra ${method} argument`, method, id, {});
        await check("extra discard argument", "discard", [], {});
        await check("null callback to promise-only discard", "discard", [], null);
        await check("missing get ID", "get");
        await check("boxed discard ID", "discard", new Number(id));
        await check("invalid warmup ID", "warmup", 1.5);
        await check("sparse remove list", "remove", Array(1));
        await check("out of range ungroup ID", "ungroup", [2 ** 53]);

        const other = await tabs.create({ url: "about:blank", active: false });
        await check("extra remove argument", "remove", other.id, {});
        lines.push(
            `still open: ${await tabs.get(other.id).then(
                () => true,
                () => false
            )}`
        );
        // An array is read as a sequence of IDs. Its JSON representation can even name a different tab.
        const ids = [other.id];
        let calls = 0;
        ids.toJSON = () => {
            ++calls;
            return [id];
        };
        await tabs.remove(ids);
        const exists = tabId =>
            tabs.get(tabId).then(
                () => true,
                () => false
            );
        const removed = !(await exists(other.id));
        lines.push(`removed intended tab: ${removed}, kept other: ${await exists(id)}, toJSON: ${calls}`);
        if (!removed) await tabs.remove(other.id);
    } finally {
        await tabs.remove(id).catch(() => {});
        parent.postMessage(lines, "*");
    }
})();
