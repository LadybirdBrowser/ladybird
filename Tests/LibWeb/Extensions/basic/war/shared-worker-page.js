(async () => {
    const url = browser.runtime.getURL("war/shared-worker.js");
    const id = crypto.randomUUID();
    const cancelled = `${url}?cancel-${id}`;
    browser.webRequest.onBeforeRequest.addListener(
        details => ({ cancel: details.url === cancelled }),
        { urls: [browser.runtime.getURL("war/*")] },
        ["blocking"]
    );
    await browser.runtime.sendMessage({ kind: "ping" });
    const load = script =>
        new Promise(resolve => {
            const worker = new SharedWorker(script);
            worker.port.onmessage = event => resolve(event.data);
            worker.onerror = () => resolve("error");
        });
    parent.postMessage([await load(`${url}?allow-${id}`), await load(cancelled)], "*");
})();
