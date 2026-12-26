// The background page of an extension that tests load as a new extension for each copy of the test, and then unload.
// Its manifest declares no ID, so that each copy gets an ID of its own.

// Answers "echo" at once, puts a script into the tab that asks with "inject", keeps "hold" waiting for an answer that
// never comes, and reloads the extension for "reload", after which it puts a script into the tab that asked.
browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message === "invalid reload") {
        try {
            browser.runtime.reload({ invalid: true });
            sendResponse("accepted");
        } catch (error) {
            sendResponse(error.name);
        }
        return;
    }
    if (message === "reload") {
        browser.storage.local.set({ injectInto: sender.tab.id }).then(() => browser.runtime.reload());
        return;
    }
    if (message?.reloadAndAsk !== undefined) {
        browser.storage.local
            .set({ injectInto: sender.tab.id, askAndReport: message.reloadAndAsk })
            .then(() => browser.runtime.reload());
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
// that opened the tab once it ran. If the content script asked for it, the load then asks the tab who answers it, while
// the script may still wait for its time to run, and posts the answer to the URL that it gave.
browser.storage.local.get(["injectInto", "askAndReport"]).then(async ({ injectInto, askAndReport }) => {
    if (injectInto === undefined) return;
    await browser.storage.local.remove(["injectInto", "askAndReport"]);
    const injected = browser.tabs.executeScript(injectInto, {
        code: `opener?.postMessage({ id: ${JSON.stringify(browser.runtime.id)}, step: "injected", value: true }, "*")`,
    });
    if (askAndReport !== undefined) {
        const answer = await browser.tabs.sendMessage(injectInto, "who").then(
            value => `resolved ${JSON.stringify(value)}`,
            error => `rejected: ${error.message}`
        );
        fetch(askAndReport, { method: "POST", body: answer, mode: "no-cors" });
    }
    await injected;
});

// Puts a script into the tab of a request that names the ID of this extension with "listen", once its page is parsed,
// which answers "who", and asks the extension to reload when the page says so.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (new URL(details.url).searchParams.get("listen") !== browser.runtime.id) return;
        const id = JSON.stringify(browser.runtime.id);
        browser.tabs.executeScript(details.tabId, {
            code: `
                browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
                    if (message === "who") sendResponse("the load before");
                });
                addEventListener("message", event => {
                    if (event.data?.reloadAndAsk === ${id})
                        browser.runtime.sendMessage({ reloadAndAsk: event.data.report });
                });
                opener?.postMessage({ id: ${id}, step: "listening", value: true }, "*");`,
            runAt: "document_end",
        });
    },
    { urls: ["*://*.unload.localhost/*"] }
);

browser.webRequest.onBeforeRequest.addListener(
    async details => {
        const parameters = new URL(details.url).searchParams;
        if (parameters.get("inject") !== browser.runtime.id) return;
        browser.tabs.executeScript(details.tabId, {
            code: `document.documentElement.dataset.injected = "yes"`,
            runAt: "document_idle",
        });
        // NB: The browser answers the requests of the extension in order, so it took the injection once this answers.
        await browser.storage.local.get("barrier");
        fetch(parameters.get("injected"), { mode: "no-cors" });
    },
    { urls: ["*://*.unload.localhost/*"] }
);
