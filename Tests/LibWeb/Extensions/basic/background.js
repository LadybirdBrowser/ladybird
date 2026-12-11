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
        case "storageChanges":
            sendResponse(storageChanges.get(message.page) ?? []);
            storageChanges.delete(message.page);
            return;
    }
    if (message === "plain") sendResponse("a message without an extension ID");
});

// The background page keeps the storage changes that it saw since a page last asked for them, by the ID that the keys
// of the page start with.
const storageChanges = new Map();
browser.storage.onChanged.addListener((changes, areaName) => {
    const namesByPage = new Map();
    for (const key of Object.keys(changes)) {
        const separator = key.indexOf(":");
        const page = key.substring(0, separator);
        if (!namesByPage.has(page)) namesByPage.set(page, []);
        namesByPage.get(page).push(key.substring(separator + 1));
    }
    for (const [page, names] of namesByPage) {
        if (!storageChanges.has(page)) storageChanges.set(page, []);
        storageChanges.get(page).push(`${areaName}: ${names.join(", ")}`);
    }
});

// The background page asks the extension's popup, and answers with what the popup answered.
browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message.kind !== "ask the popup") return;
    browser.runtime.sendMessage({ kind: "to the popup" }).then(sendResponse, () => sendResponse(null));
    return true;
});

// A second listener, which answers only what the first does not.
browser.runtime.onMessage.addListener(message => {
    if (message.kind === "second") return Promise.resolve("answered by the second listener");
});

// The background page cancels and redirects requests to the hosts that it has the host permission for.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        const path = new URL(details.url).pathname;
        if (path.endsWith("/ready") || path.includes("/blocked")) return { cancel: true };
        if (path.endsWith("/redirected")) return { redirectUrl: details.url.replace(/redirected$/, "target") };
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url.endsWith("/image-blocked")) return { cancel: true };
    },
    { urls: ["<all_urls>"], types: ["image"] },
    ["blocking"]
);
// A listener that never answers keeps no cancel from deciding.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url.endsWith("/blocked-while-pending")) return new Promise(() => {});
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);
for (const type of ["main_frame", "sub_frame"]) {
    browser.webRequest.onBeforeRequest.addListener(
        details => {
            if (details.url.endsWith(`/${type}-only`))
                return { redirectUrl: details.url.replace(/[^/]*$/, "frame-target") };
        },
        { urls: ["<all_urls>"], types: [type] },
        ["blocking"]
    );
}
