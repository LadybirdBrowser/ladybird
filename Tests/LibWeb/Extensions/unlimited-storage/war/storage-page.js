// Keeps more in storage.local than an extension without the unlimitedStorage permission may, and a few MiB in
// IndexedDB, which it opens again after the page reloads.
const describe = promise =>
    promise.then(
        value => JSON.stringify(value),
        error => `error: ${error.message}`
    );

const request = idbRequest =>
    new Promise((resolve, reject) => {
        idbRequest.onsuccess = () => resolve(idbRequest.result);
        idbRequest.onerror = () => reject(idbRequest.error);
    });

const openDatabase = () => {
    const opening = indexedDB.open("test", 1);
    opening.onupgradeneeded = () => opening.result.createObjectStore("values");
    return request(opening);
};

const value = "x".repeat(4 * 1024 * 1024);

(async () => {
    const lines = [];
    const database = await openDatabase();
    if (!location.search) {
        const local = browser.storage.local;
        const large = "y".repeat(40 * 1024 * 1024);
        lines.push(`set 40 MiB: ${await describe(local.set({ large }))}`);
        lines.push(`getBytesInUse: ${await describe(local.getBytesInUse(null))}`);
        lines.push(`get: ${await local.get("large").then(items => items.large === large)}`);
        lines.push(`remove: ${await describe(local.remove("large"))}`);
        lines.push(`getBytesInUse after remove: ${await describe(local.getBytesInUse(null))}`);

        const store = database.transaction("values", "readwrite").objectStore("values");
        lines.push(`put: ${await request(store.put(value, "key"))}`);
        const stored = await request(database.transaction("values").objectStore("values").get("key"));
        lines.push(`get from IndexedDB: ${stored === value}`);
        database.close();
        sessionStorage.setItem("lines", JSON.stringify(lines));
        location.replace(`${location.href}?again`);
        return;
    }
    lines.push(...JSON.parse(sessionStorage.getItem("lines")));
    const stored = await request(database.transaction("values").objectStore("values").get("key"));
    lines.push(`get from IndexedDB after reload: ${stored === value}`);
    parent.postMessage(lines, "*");
})().catch(error => parent.postMessage([`error: ${error}`], "*"));
