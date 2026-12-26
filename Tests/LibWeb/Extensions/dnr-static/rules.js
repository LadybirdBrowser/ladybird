addEventListener("message", async event => {
    const { method, args, callback } = event.data;
    try {
        const value = callback
            ? await new Promise(resolve => chrome.declarativeNetRequest[method](...args, resolve))
            : await browser.declarativeNetRequest[method](...args);
        parent.postMessage({ value }, "*");
    } catch (error) {
        parent.postMessage({ error: String(error) }, "*");
    }
});
