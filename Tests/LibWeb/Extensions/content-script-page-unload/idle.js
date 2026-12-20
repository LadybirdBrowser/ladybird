if (location.search === "?" + new URL(browser.runtime.getURL("/")).host) {
    document.body.dataset.idle = "entered";
    window.wrappedJSObject.copy = cloneInto({ value: 5 }, window);
}
