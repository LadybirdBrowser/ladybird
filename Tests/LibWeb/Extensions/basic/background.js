// The background page answers the extension's other pages over a BroadcastChannel, with what it could do.
const channel = new BroadcastChannel("background");

// A background page has no tab or window that script can close.
window.close();

async function describe(promise) {
    try {
        return await promise;
    } catch (error) {
        return `${error.name}`;
    }
}

function openDatabase() {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open("background", 1);
        request.onupgradeneeded = () => request.result.createObjectStore("values");
        request.onsuccess = () => {
            const transaction = request.result.transaction("values", "readwrite");
            transaction.objectStore("values").put("stored", "key");
            const get = transaction.objectStore("values").get("key");
            transaction.oncomplete = () => resolve(get.result);
            transaction.onerror = () => reject(transaction.error);
        };
        request.onerror = () => reject(request.error);
    });
}

const report = (async () => ({
    url: location.href,
    closed: window.closed,
    timer: await new Promise(resolve => setTimeout(() => resolve("fired"), 0)),
    fetch: await describe(
        fetch("/private.txt")
            .then(response => response.text())
            .then(text => text.trim())
    ),
    indexedDB: await describe(openDatabase()),
    visibilityState: document.visibilityState,
}))();

channel.onmessage = async event => {
    if (event.data === "ping") channel.postMessage({ type: "report", report: await report });
};

report.then(() => channel.postMessage({ type: "ready" }));
