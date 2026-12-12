// The background page of an extension that tests load as a new extension for each copy of the test, and then unload.
// Its manifest declares no ID, so that each copy gets an ID of its own.

// Answers "echo" at once, and keeps "hold" waiting for an answer that never comes.
browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message === "echo") {
        sendResponse("echo");
        return;
    }
    if (message === "hold") return true;
});

browser.runtime.onConnect.addListener(port => {
    port.onMessage.addListener(message => port.postMessage(message));
});

// Cancels the requests that name the ID of this extension.
browser.webRequest.onBeforeRequest.addListener(
    details => ({ cancel: new URL(details.url).searchParams.get("cancel") === browser.runtime.id }),
    { urls: ["*://*.unload.localhost/*"] },
    ["blocking"]
);
