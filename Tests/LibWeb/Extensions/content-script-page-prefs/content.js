(async () => {
    if (location.search !== "?" + new URL(browser.runtime.getURL("/")).host) return;
    try {
        const start = document.readyState;
        await browser.storage.local.set({ options: { size: 42 }, enabled: true });
        const prefs = await browser.storage.local.get(["enabled", "options"]);
        prefs.start = start;
        window.wrappedJSObject.prefs = cloneInto(prefs, window);
        XPCNativeWrapper(window.wrappedJSObject.prefs);
        const script = document.createElement("script");
        script.src = browser.runtime.getURL("resources/read.js");
        script.onerror = () => parent.postMessage("Script load failed", "*");
        document.documentElement.append(script);
    } catch (e) {
        parent.postMessage(String(e), "*");
    }
})();
