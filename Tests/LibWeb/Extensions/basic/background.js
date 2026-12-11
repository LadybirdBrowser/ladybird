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
    // A background page has no window that one it opens could be shown next to.
    windowOpen: String(window.open("about:blank")),
    // Nobody answers the dialogs of a background page, so they close at once.
    dialogs: [alert("alert"), confirm("confirm"), prompt("prompt", "default")].map(String).join(", "),
}))();

channel.onmessage = async event => {
    if (event.data === "ping") channel.postMessage({ type: "report", report: await report });
};

report.then(() => channel.postMessage({ type: "ready" }));

// The background page answers runtime.sendMessage() of the extension's other pages in each way that a listener can.
browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    switch (message.kind) {
        case "ping":
            sendResponse("pong");
            return;
        case "echo":
            sendResponse({ message: message.value, sender });
            return;
        case "promise":
            return Promise.resolve("answered with a promise");
        case "later":
            setTimeout(() => sendResponse("answered later"), 0);
            return true;
        case "reject":
            return Promise.reject(new Error("the listener rejected"));
        case "function":
            sendResponse(() => {});
            return;
        case "too long":
            sendResponse("x".repeat(64 * 1024 * 1024));
            return;
        case "throwing then":
            return {
                get then() {
                    throw new Error("then");
                },
            };
        case "throwing message":
            return Promise.reject({
                get message() {
                    throw new Error("message");
                },
            });
    }
    if (message === "plain") sendResponse("a message without an extension ID");
});

// A second listener, which answers only what the first does not.
browser.runtime.onMessage.addListener(message => {
    if (message.kind === "second") return Promise.resolve("answered by the second listener");
});
