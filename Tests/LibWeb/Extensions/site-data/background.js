// Writes data into the stores of the origin of the extension, and tells what they hold.
const openDatabase = () =>
    new Promise((resolve, reject) => {
        const request = indexedDB.open("site-data", 1);
        request.onupgradeneeded = () => request.result.createObjectStore("store");
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });

const write = async () => {
    localStorage.setItem("key", "value");
    const database = await openDatabase();
    await new Promise((resolve, reject) => {
        const transaction = database.transaction("store", "readwrite");
        transaction.objectStore("store").put("value", "key");
        transaction.oncomplete = resolve;
        transaction.onerror = () => reject(transaction.error);
    });
    database.close();
    const cache = await caches.open("site-data");
    await cache.put("https://site-data.localhost/cached", new Response("value"));
};

const read = async () => {
    const databases = (await indexedDB.databases()).map(database => database.name);
    const cacheNames = await caches.keys();
    return `localStorage: ${localStorage.length}, IndexedDB: [${databases}], caches: [${cacheNames}]`;
};

browser.runtime.onMessage.addListener(async message => {
    if (message === "write") await write();
    return read();
});
