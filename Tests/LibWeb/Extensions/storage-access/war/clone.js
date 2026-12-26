// Some extensions save icons fetched from their package and make object URLs each time they start.
(async () => {
    const lines = [];
    const { local, session, sync } = browser.storage;
    const source = "icon".repeat(5000);
    const icon = new Blob([source], { type: "text/plain" });
    const describe = async blob => {
        if (!(blob instanceof Blob)) return "missing Blob";
        const url = URL.createObjectURL(blob);
        const text = await (await fetch(url)).text();
        URL.revokeObjectURL(url);
        return `${blob.type}, ${text === source}`;
    };

    if (!location.search) {
        const changes = [];
        browser.storage.onChanged.addListener((items, area) => {
            if (area === "local" && items.card?.newValue?.bytes) items.card.newValue.bytes[0] = 9;
        });
        local.onChanged.addListener(items => {
            if (!items.card) return;
            const { oldValue, newValue } = items.card;
            changes.push(`${Object.keys(items.card).sort()}, ${oldValue?.bytes?.[0]}, ${newValue?.bytes?.[0]}`);
        });

        await local.set({ label: "first", ["__proto__"]: icon });
        lines.push(`saved icon: ${await describe((await local.get("__proto__")).__proto__)}`);
        const bytes = new Uint8Array([5, 6]);
        const card = { bytes, other: bytes, date: new Date(5000) };
        card.self = card;
        await local.set({ card });
        bytes[0] = 8;
        const copy = (await local.get()).card;
        lines.push(`read: ${copy.bytes[0]}, ${copy.other === copy.bytes}, ${copy.self === copy}, ${+copy.date}`);
        await local.set({ card: "plain" });
        await local.set({ card, label: "a longer label", fake: { newClone: "plain", oldClone: "text" } });
        lines.push(`changes: ${changes.join(" / ")}`);

        const file = new File(["text"], "note", { lastModified: 12 });
        await session.set({ files: new Map([["note", file]]) });
        const saved = await new Promise(resolve => chrome.storage.session.get("files", items => resolve(items.files)));
        const note = saved.get("note");
        lines.push(`session: ${note.name}, ${note.lastModified}, ${await note.text()}`);
        const defaults = await session.get({ files: 1, missing: new Set([42]) });
        lines.push(`defaults: ${defaults.files instanceof Map}, ${defaults.missing.has(42)}`);

        let reads = 0;
        const values = {
            get list() {
                ++reads;
                return [undefined, , NaN, -0, 7n];
            },
        };
        await session.set({ values });
        const { list } = (await session.get("values")).values;
        lines.push(
            `values: ${reads}, ${0 in list}, ${1 in list}, ${Number.isNaN(list[2])}, ${Object.is(list[3], -0)}, ${typeof list[4]}`
        );
        try {
            await local.set({ card: "changed", invalid: new WeakMap() });
            lines.push("saved an uncloneable item");
        } catch (error) {
            lines.push(`rejected: ${error.name}`);
        }

        await sync.set({ icon });
        await chrome.storage.local.set({ json: icon });
        lines.push(`JSON: ${JSON.stringify(await sync.get())}, ${JSON.stringify(await local.get("json"))}`);
    } else {
        const { card, label, fake } = await local.get();
        lines.push(`after restart: ${label}, ${card.bytes[0]}, ${card.date instanceof Date}, ${card.self === card}`);
        lines.push(`ordinary object: ${fake.newClone}, ${fake.oldClone}`);
        lines.push(`session keys: ${(await session.getKeys()).length}`);
        await local.remove(["label", "fake", "json", "card"]);
        lines.push(`remaining icon: ${await describe((await local.get()).__proto__)}`);
        let removed;
        local.onChanged.addListener(items => {
            if (Object.hasOwn(items, "__proto__")) removed = items.__proto__.oldValue;
        });
        await local.clear();
        lines.push(`removed icon: ${await describe(removed)}, ${await local.getBytesInUse()} bytes left`);

        // A write of undefined replaces a value. JSON alone won't tell a missing key from an undefined one.
        const describeKey = items => (Object.hasOwn(items, "key") ? String(items.key) : "absent");
        for (const name of ["local", "sync", "session"]) {
            const area = browser.storage[name];
            const missing = await area.get({ key: undefined });
            await area.set({ key: "old" });
            await area.set({ key: undefined });
            const values = [missing, await area.get(), await area.get("key"), await area.get({ key: "fallback" })];
            lines.push(
                `${name} undefined: ${(await area.getKeys()).includes("key")}, ${values.map(describeKey).join(", ")}`
            );
            await area.remove("key");
        }
    }
    parent.postMessage(lines, "*");
})().catch(error => parent.postMessage([String(error)], "*"));
