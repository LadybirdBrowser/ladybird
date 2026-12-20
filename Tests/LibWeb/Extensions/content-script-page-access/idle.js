(() => {
    if (location.search !== "?" + new URL(browser.runtime.getURL("/")).host) return;
    const report = document.getElementById("cs");
    report.textContent += "\nidle kept handle: " + (window.__kept === window.wrappedJSObject);
    window.__kept.idleData = cloneInto({ n: 2 }, window);
    document.dispatchEvent(new Event("cs-done"));
})();
