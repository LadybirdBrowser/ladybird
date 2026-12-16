if (window === top) {
    browser.runtime.onMessage.addListener(url => browser.identity.launchWebAuthFlow({ url, interactive: true }));
} else {
    addEventListener("message", async ({ data }) => {
        const result = await browser.runtime.sendMessage(data).catch(error => error.message);
        parent.postMessage({ result }, "*");
    });
    parent.postMessage({ ready: true }, "*");
}
