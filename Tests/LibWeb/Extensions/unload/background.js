// The background page of an extension that tests load as a new extension for each copy of the test, and then unload.
// Its manifest declares no ID, so that each copy gets an ID of its own.

// Answers "echo" at once, puts a script into the tab that asks with "inject", keeps "hold" waiting for an answer that
// never comes, and reloads the extension for "reload", after which it puts a script into the tab that asked.
browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message === "reload") {
        browser.storage.local.set({ injectInto: sender.tab.id }).then(() => browser.runtime.reload());
        return;
    }
    if (message === "echo") {
        sendResponse("echo");
        return;
    }
    if (message === "inject") {
        browser.tabs.executeScript(sender.tab.id, { code: "void 0" }).then(() => sendResponse("injected"));
        return true;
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

// The load after a reload puts a script into the tab whose content script asked for the reload, which tells the window
// that opened the tab once it ran.
browser.storage.local.get("injectInto").then(async ({ injectInto }) => {
    if (injectInto === undefined) return;
    await browser.storage.local.remove("injectInto");
    await browser.tabs.executeScript(injectInto, {
        code: `opener?.postMessage({ id: ${JSON.stringify(browser.runtime.id)}, step: "injected", value: true }, "*")`,
    });
});
