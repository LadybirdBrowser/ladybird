const disk = location.search === "?disk";
internals.setHttpMemoryCacheEnabled(!disk);
const headers = disk ? { "X-Ladybird-Enable-Disk-Cache": "1" } : {};
let worker;
browser.runtime.onMessage.addListener(request => {
    if (typeof request === "string") return fetch(request, { headers }).then(response => response.text());

    // The test sends one request at a time. Reuse the same worker across clears.
    worker ??= new Worker("cache-worker.js");
    return new Promise((resolve, reject) => {
        worker.onmessage = event => resolve(event.data);
        worker.onerror = event => reject(new Error(event.message));
        worker.postMessage(request.worker);
    });
});
browser.runtime.sendMessage("ready");
