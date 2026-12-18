if (location.hostname === new URL(browser.runtime.getURL("")).hostname + ".debugging.localhost") {
    addEventListener("stop-parsing", () => window.stop());
}
