if (location.hostname === new URL(browser.runtime.getURL("")).hostname + ".debugging.localhost") {
    globalThis.isolated = true;
    console.log("isolated log", { secret: 1 });
    console.warn("isolated warning");
    console.error("isolated error");
    console.info("isolated info");
    console.debug("isolated debug");
    console.assert(false, "isolated assertion");
    function traceFromContent() {
        console.trace("isolated trace");
    }
    traceFromContent();
    addEventListener("message", event => {
        if (event.data === "live") console.log("live", { secret: 2 });
    });
    Promise.reject(new Error("isolated rejection"));
    Promise.reject("plain rejection");
    queueMicrotask(() => {
        throw "plain throw";
    });
    browser.runtime.sendMessage("missing@example.org", "test");
    window.postMessage("ran", "*");
    throw new Error("isolated throw");
}
