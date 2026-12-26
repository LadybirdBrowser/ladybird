// Runs the calls of the downloads API that the test which framed this page asks for, and tells it of the events.
// Only this listener should see its edits.
browser.downloads.onCreated.addListener(item => (item.state = "edited"));
browser.downloads.onChanged.addListener(change => {
    if (change.state) change.state.previous = "edited";
});
for (const name of ["onCreated", "onChanged", "onErased"])
    browser.downloads?.[name].addListener(argument => parent.postMessage({ event: name, argument }, "*"));
addEventListener("message", async event => {
    const { id, call, args } = event.data;
    try {
        let result;
        if (call === "namespace") {
            result = typeof browser.downloads;
        } else if (call === "downloadBlob") {
            const { text, type, ...options } = args;
            result = await browser.downloads.download({
                ...options,
                url: URL.createObjectURL(new Blob([text], { type })),
            });
        } else if (call === "chromeGetFileIcon") {
            result = await new Promise(resolve =>
                chrome.downloads.getFileIcon(args, ...event.data.extra, icon =>
                    resolve(chrome.runtime.lastError?.message ?? icon)
                )
            );
        } else if (call === "searchWithoutIterator") {
            const iterator = Array.prototype[Symbol.iterator];
            delete Array.prototype[Symbol.iterator];
            try {
                result = (await browser.downloads.search(args)).length;
            } finally {
                Array.prototype[Symbol.iterator] = iterator;
            }
        } else {
            result = await browser.downloads[call](args, ...event.data.extra);
        }
        parent.postMessage({ id, result }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
