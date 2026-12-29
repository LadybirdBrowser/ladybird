browser.runtime.onMessage.addListener(message => {
    if (message === "where") return Promise.resolve(location.href);
});
