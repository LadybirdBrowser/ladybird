(async () => {
    const before = await browser.runtime.sendMessage("ping");
    // NB: A blocking listener of this page holds the load of the second background script for ever. The call that
    //     follows answers after the listener was added.
    browser.webRequest.onBeforeRequest.addListener(
        () => new Promise(() => {}),
        { urls: [browser.runtime.getURL("late.js")] },
        ["blocking"]
    );
    await browser.runtime.getPlatformInfo();
    const stopped = new Promise(resolve =>
        browser.runtime.onMessage.addListener(message => {
            if (message === "stopped") resolve();
        })
    );
    localStorage.setItem("stop", "1");
    browser.extension.getBackgroundPage().location.reload();
    await stopped;
    const after = await browser.runtime.sendMessage("ping");
    parent.postMessage(`before: ${before}; after: ${after}`, "*");
})();
