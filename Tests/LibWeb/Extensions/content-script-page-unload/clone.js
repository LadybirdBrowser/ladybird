if (location.search === "?" + new URL(browser.runtime.getURL("/")).host) {
    const callback = () => {
        document.documentElement.dataset.ran = "yes";
        return 1;
    };
    window.wrappedJSObject.callback = cloneInto(callback, window, { cloneFunctions: true });
}
