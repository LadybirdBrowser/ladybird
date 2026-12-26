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

// The timers of a background page do not wait for the wake-ups of a hidden page, which are an hour apart here.
internals.setHiddenDocumentTimerWakeUpInterval(60 * 60 * 1000);

const report = (async () => ({
    url: location.href,
    script: browser.runtime.getManifest().background.scripts[0] === document.currentScript.src,
    closed: window.closed,
    timer: await new Promise(resolve => setTimeout(() => resolve("fired"), 0)),
    delayedTimer: await new Promise(resolve => setTimeout(() => resolve("fired"), 10)),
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
        case "send back":
            // NB: The message of the background page goes to the extension's other pages, as the page that asked for it.
            browser.runtime.sendMessage({ kind: "sent back", id: message.id }).then(() => sendResponse(true));
            return true;
        case "promise":
            return Promise.resolve("answered with a promise");
        case "later":
            setTimeout(() => sendResponse("answered later"), 0);
            return true;
        case "late callback":
            queueMicrotask(() => sendResponse("expired"));
            return false;
        case "reject":
            return Promise.reject(new Error("the listener rejected"));
        case "function":
            sendResponse(() => {});
            return;
        case "too long":
            sendResponse("x".repeat(64 * 1024 * 1024));
            return;
        case "read then": {
            let reads = 0;
            const answer = Promise.resolve();
            Object.defineProperty(answer, "then", {
                get() {
                    ++reads;
                    return function (resolve) {
                        resolve({ reads, receiver: this === answer });
                    };
                },
            });
            return answer;
        }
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
        case "setSessionThenLocal":
            return browser.storage.session
                .set({ [message.key]: 1 })
                .then(() => browser.storage.local.set({ [message.key]: 1 }))
                .then(() => browser.storage.session.remove(message.key))
                .then(() => browser.storage.local.remove(message.key));
        case "installed":
            sendResponse(installed);
            return;
        case "started":
            sendResponse(started);
            return;
        case "colorSchemeChange":
            colorSchemeChanges = colorSchemeChanges.then(() => changeColorScheme().then(sendResponse));
            return true;
        case "storageChanges":
            sendResponse(storageChanges.get(message.page) ?? []);
            storageChanges.delete(message.page);
            return;
    }
    if (message === "plain") sendResponse("a message without an extension ID");
});

// Nothing renders the background page, and it still learns that its color scheme changed. It changes the scheme for one
// page at a time, as other copies of a test may ask at the same time.
let colorSchemeChanges = Promise.resolve();
function changeColorScheme() {
    const query = matchMedia("(prefers-color-scheme: dark)");
    const isDark = !query.matches;
    const changed = new Promise(resolve =>
        query.addEventListener("change", event => resolve(event.matches === isDark), { once: true })
    );
    internals.setPreferredColorScheme(isDark ? "dark" : "light");
    return changed;
}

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

// The details of runtime.onInstalled, which fires once the background page loaded.
let installed = null;
browser.runtime.onInstalled.addListener(details => (installed = details));

// Whether runtime.onStartup fired, which it does not for an extension that the browser tells of its install.
let started = false;
browser.runtime.onStartup.addListener(() => (started = true));

// The background page echoes what comes over the ports named "echo:", and closes such a port when it gets "bye". It
// closes every other port at once, as it does not use them.
browser.runtime.onConnect.addListener(port => {
    if (!port.name.startsWith("echo:")) {
        port.disconnect();
        return;
    }
    port.onMessage.addListener((message, from) => {
        if (message === "bye") {
            port.disconnect();
            return;
        }
        from.postMessage({
            echo: message,
            sameObject: from === port,
            senderId: port.sender.id === browser.runtime.id,
            senderUrl: port.sender.url.endsWith("/war/ports-page.html"),
            senderTab: typeof port.sender.tab,
            senderDocumentId: port.sender.documentId,
            senderLifecycle: port.sender.documentLifecycle,
        });
    });
});

// A second listener, which answers only what the first does not.
browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message.kind === "late callback") {
        queueMicrotask(() => sendResponse("kept open"));
        return true;
    }
    if (message.kind === "second") return Promise.resolve("answered by the second listener");
});

// The background page cancels and redirects requests to the hosts that it has the host permission for.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        const path = new URL(details.url).pathname;
        if (path.endsWith("/ready") || path.includes("/blocked")) return { cancel: true };
        if (path.endsWith("/redirected")) return { redirectUrl: details.url.replace(/redirected$/, "target") };
        if (details.method === "PUT" && path.endsWith("/redirected-put"))
            return { redirectUrl: details.url.replace(/redirected-put$/, "put-target") };
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url.endsWith("/image-blocked")) return { cancel: true };
    },
    // NB: Patterns of URLs whose requests no extension is told of are valid in the filter, and match nothing.
    { urls: ["<all_urls>", "data:*", "moz-extension://*/*", "chrome-extension://*/*"], types: ["image"] },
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
// A listener holds the answer for each URL that ends with /events-held, until a page of the extension tells it to cancel
// the request, and tells the pages of the extension that it holds the request.
const heldRequests = new Map();
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (!details.url.endsWith("/events-held")) return;
        browser.runtime.sendMessage({ kind: "held", url: details.url });
        return new Promise(resolve => heldRequests.set(details.url, resolve));
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);
browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message.kind !== "cancel held") return;
    heldRequests.get(message.url)?.({ cancel: true });
    heldRequests.delete(message.url);
    // NB: The Hub takes the answer of the listener before it takes a later call of the API, which it answers after.
    browser.storage.local.get("held").then(() => sendResponse(true));
    return true;
});
// A navigation of a tab that ends with /to-exposed-page goes to a web-accessible page of the extension instead.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        // NB: The query of the page is the ID of the copy of the test that the URL ends with.
        if (details.url.includes("/to-exposed-page-"))
            return {
                redirectUrl: `${browser.runtime.getURL("war/redirect-target.html")}?${details.url.split("/to-exposed-page-")[1]}`,
            };
    },
    { urls: ["<all_urls>"], types: ["main_frame"] },
    ["blocking"]
);
// The first request for each URL that ends with /cancel-when-again goes through, and each later one is canceled, as
// after the filters of a content blocker changed.
const seenBeforeCancel = new Set();
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (!details.url.endsWith("/cancel-when-again")) return;
        if (seenBeforeCancel.has(details.url)) return { cancel: true };
        seenBeforeCancel.add(details.url);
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

// Two listeners of the page that see other details of an event both answer it, once both of them got it, and the
// one that changes the headers answers last.
const listenersOfTwoGroups = new Map();
const twoGroupsGotEvent = url => {
    let calls = listenersOfTwoGroups.get(url);
    if (!calls) {
        calls = { count: 0 };
        calls.both = new Promise(resolve => (calls.resolve = resolve));
        listenersOfTwoGroups.set(url, calls);
    }
    if (++calls.count === 2) calls.resolve();
    return calls.both;
};
browser.webRequest.onBeforeSendHeaders.addListener(
    details => {
        if (details.url.endsWith("/send-headers-two-groups")) return twoGroupsGotEvent(details.url).then(() => ({}));
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);

// The background page adds a header to requests, changes the headers of responses, and cancels and redirects requests
// once their response headers arrived.
browser.webRequest.onBeforeSendHeaders.addListener(
    details => {
        const path = new URL(details.url).pathname;
        if (path.endsWith("/send-headers-two-groups")) {
            const headers = [...details.requestHeaders, { name: "X-Extension", value: "answered last" }];
            return twoGroupsGotEvent(details.url)
                .then(() => {})
                .then(() => {})
                .then(() => ({ requestHeaders: headers }));
        }
        if (path.endsWith("/send-headers") || path.endsWith("/send-headers-cached"))
            return { requestHeaders: [...details.requestHeaders, { name: "X-Extension", value: "added" }] };
        if (path.endsWith("/send-cookies")) {
            const cookies = [
                { name: "Cookie", value: "a=1" },
                { name: "Cookie", value: "b=2" },
            ];
            return { requestHeaders: [...details.requestHeaders, ...cookies] };
        }
        // NB: The validators that the cache added are in the headers, but leave the request once it changes them.
        if (path.endsWith("/send-headers-validators")) {
            const validators = details.requestHeaders
                .filter(header => ["if-none-match", "if-modified-since"].includes(header.name.toLowerCase()))
                .map(header => header.name.toLowerCase());
            if (validators.length > 0)
                return {
                    requestHeaders: [
                        ...details.requestHeaders,
                        { name: "X-Seen-Validators", value: validators.join(",") },
                    ],
                };
        }
        const asksForChange = details.requestHeaders.some(header => header.name.toLowerCase() === "x-change");
        if (path.endsWith("/send-headers-not-modified") && asksForChange) {
            const conditional = [
                { name: "If-Modified-Since", value: new Date(0).toUTCString() },
                { name: "X-Ladybird-Respond-With-Not-Modified", value: "1" },
            ];
            return { requestHeaders: [...details.requestHeaders, ...conditional] };
        }
    },
    { urls: ["<all_urls>"] },
    ["blocking", "requestHeaders"]
);
browser.webRequest.onHeadersReceived.addListener(
    details => {
        const path = new URL(details.url).pathname;
        if (path.endsWith("/headers-blocked")) return { cancel: true };
        if (details.method === "PUT" && path.endsWith("/headers-canceled-put")) return { cancel: true };
        if (path.endsWith("/headers-redirected")) return { redirectUrl: browser.runtime.getURL("war/exposed.txt") };
        // NB: The headers are more than the Hub reads, and are left out, but not the redirect.
        if (path.endsWith("/headers-redirected-with-too-much"))
            return {
                redirectUrl: browser.runtime.getURL("war/exposed.txt"),
                responseHeaders: [{ name: "X-Too-Long", value: "x".repeat(5 * 1024 * 1024) }],
            };
        // NB: The cookie that the opening handshake of a WebSocket to this host sets is left out.
        if (details.type === "websocket" && new URL(details.url).hostname === "strip-cookie.webrequest.localhost")
            return {
                responseHeaders: details.responseHeaders.filter(header => header.name.toLowerCase() !== "set-cookie"),
            };
        // NB: The headers are not valid, so those of the next listener replace them.
        if (path.endsWith("/headers-first-valid")) return { responseHeaders: [{ name: "X Invalid", value: "1" }] };
        if (path.endsWith("/headers-to-private")) return { redirectUrl: browser.runtime.getURL("private.txt") };
        if (path.includes("/headers-changed")) {
            const headers = details.responseHeaders.filter(header => header.name.toLowerCase() !== "x-remove");
            headers.push({ name: "X-Extension", value: `saw ${details.statusCode}` });
            headers.push({
                name: "Access-Control-Expose-Headers",
                value: "X-Extension, X-Remove, X-Ladybird-Disk-Cache-Status",
            });
            return { responseHeaders: headers };
        }
    },
    { urls: ["<all_urls>"] },
    ["blocking", "responseHeaders"]
);
browser.webRequest.onHeadersReceived.addListener(
    details => {
        if (!details.url.endsWith("/headers-first-valid")) return;
        const headers = [...details.responseHeaders, { name: "X-Extension", value: "valid" }];
        headers.push({ name: "Access-Control-Expose-Headers", value: "X-Extension" });
        return { responseHeaders: headers };
    },
    { urls: ["<all_urls>"] },
    ["blocking", "responseHeaders"]
);
// A listener of the same page that sees other details of the event decides as well.
browser.webRequest.onHeadersReceived.addListener(
    details => {
        if (details.url.endsWith("/headers-blocked-by-another-listener")) return { cancel: true };
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);
