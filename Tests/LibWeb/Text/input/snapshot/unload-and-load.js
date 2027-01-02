// Has the browser save the page and load it in another process, where this returns first thing as the page goes on.
async function unloadAndLoad({ giveWrongKey = false, stopAtFirst = false } = {}) {
    if (document.readyState !== "complete")
        await new Promise(resolve => addEventListener("load", () => resolve(), { once: true }));
    // NB: A page is still loading while its load event is dispatched, and such a page is not unloaded.
    await new Promise(resolve => setTimeout(resolve));

    const processThatSavesPage = internals.webContentProcessId();
    const { promise, resolve } = Promise.withResolvers();
    document.addEventListener("resume", function pageGoesOn() {
        // A page that could not be saved goes on, too, and the browser fails the test.
        if (internals.webContentProcessId() === processThatSavesPage) return;
        document.removeEventListener("resume", pageGoesOn);
        resolve();
    });
    internals.unloadAndLoadThroughUIProcess(giveWrongKey, stopAtFirst);
    return promise;
}
