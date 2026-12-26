// Uses each storage area, and reports what it holds and which changes the pages of the extension saw.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    // NB: Other copies of this page may use the storage at the same time, and it outlives them, so each copy uses only
    //     keys that start with an ID of its own, and reports only those, without the ID.
    const page = crypto.randomUUID();
    const prefix = `${page}:`;
    const key = name => prefix + name;
    const keys = object => Object.fromEntries(Object.entries(object).map(([name, value]) => [key(name), value]));
    const own = object =>
        Object.fromEntries(
            Object.entries(object)
                .filter(([name]) => name.startsWith(prefix))
                .map(([name, value]) => [name.substring(prefix.length), value])
        );
    const describeOwn = async promise => {
        try {
            return JSON.stringify(own(await promise));
        } catch (error) {
            return `error: ${error.message}`;
        }
    };
    const storageChanges = () => browser.runtime.sendMessage({ kind: "storageChanges", page });

    // The following two listeners should still see the original values, including the nested array.
    browser.storage.onChanged.addListener(changes => {
        const change = changes[key("b")];
        if (change) (change.newValue ?? change.oldValue).c.push("edited");
    });
    browser.storage.onChanged.addListener((changes, areaName) => {
        if (Object.keys(own(changes)).length > 0) report(`onChanged in ${areaName}: ${JSON.stringify(own(changes))}`);
    });
    browser.storage.local.onChanged.addListener(changes => {
        if (Object.keys(own(changes)).length > 0) report(`local.onChanged: ${JSON.stringify(own(changes))}`);
    });

    report(
        `set: ${await describe(browser.storage.local.set(keys({ a: 1, b: { c: [true, undefined], u: undefined }, u: undefined })))}`
    );
    report(`set without a change: ${await describe(browser.storage.local.set(keys({ a: 1 })))}`);
    report(`get(): ${await describeOwn(browser.storage.local.get())}`);
    report(`get("a"): ${await describeOwn(browser.storage.local.get(key("a")))}`);
    report(`get(["a", "x"]): ${await describeOwn(browser.storage.local.get([key("a"), key("x")]))}`);
    report(`get({ a: 5, x: 6 }): ${await describeOwn(browser.storage.local.get(keys({ a: 5, x: 6 })))}`);
    report(`get({ x: NaN }): ${await describeOwn(browser.storage.local.get(keys({ x: NaN })))}`);
    report(
        `get({ a: undefined, x: undefined, y: { u: undefined } }): ${await describeOwn(
            browser.storage.local.get(keys({ a: undefined, x: undefined, y: { u: undefined } }))
        )}`
    );
    report(
        `chrome get({ a: undefined, x: 5 }): ${await describeOwn(chrome.storage.local.get(keys({ a: undefined, x: 5 })))}`
    );
    const defaultObject = { toJSON: () => undefined };
    report(
        `chrome get with an object default: ${await describeOwn(chrome.storage.local.get(keys({ a: defaultObject })))}`
    );
    for (const [method, argument] of [
        ["get", NaN],
        ["get", [key("b"), 2]],
        ["getBytesInUse", Infinity],
        ["getBytesInUse", {}],
        ["remove", null],
        ["remove", [key("a"), 2]],
    ]) {
        const label = `${method} with ${Array.isArray(argument) ? "mixed keys" : String(argument)}`;
        try {
            await describe(browser.storage.local[method](argument));
            report(`${label}: returned a promise`);
        } catch (error) {
            report(`${label}: ${error.name}`);
        }
    }
    report(`getBytesInUse("a"): ${await describe(browser.storage.local.getBytesInUse(key("a")))}`);
    const ownKeys = async area => {
        const keys = await area.getKeys();
        return JSON.stringify(keys.filter(name => name.startsWith(prefix)).map(name => name.substring(prefix.length)));
    };
    report(`getKeys(): ${await ownKeys(browser.storage.local)}`);
    report(`session getKeys(): ${await ownKeys(browser.storage.session)}`);
    report(`remove("a"): ${await describe(browser.storage.local.remove(key("a")))}`);
    report(`get() after remove: ${await describeOwn(browser.storage.local.get(null))}`);
    report(`set a function: ${await describe(browser.storage.local.set(keys({ f: () => {} })))}`);
    try {
        browser.storage.local.set(1);
    } catch (error) {
        report(`set(1): ${error.name}`);
    }

    report(`sync quotas: ${browser.storage.sync.QUOTA_BYTES} ${browser.storage.sync.QUOTA_BYTES_PER_ITEM}`);
    report(`sync item too large: ${await describe(browser.storage.sync.set(keys({ k: "x".repeat(8192) })))}`);
    report(`sync set: ${await describe(browser.storage.sync.set(keys({ s: "sync" })))}`);
    report(`session set: ${await describe(browser.storage.session.set(keys({ s: "session" })))}`);
    report(`local after the other areas: ${await describeOwn(browser.storage.local.get())}`);

    await new Promise(resolve =>
        chrome.storage.local.get(key("b"), items => {
            report(`chrome callback: ${JSON.stringify(own(items))}, lastError: ${chrome.runtime.lastError}`);
            resolve();
        })
    );
    // NB: Each copy removes only its own items, as clear() would remove those of the other copies too.
    report(`remove the rest: ${await describe(browser.storage.local.remove([key("b"), key("u")]))}`);
    await browser.storage.sync.remove(key("s"));
    await browser.storage.session.remove(key("s"));
    report(`background page saw: ${await describe(storageChanges())}`);

    parent.postMessage(lines, "*");
})();
