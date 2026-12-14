(async () => {
    // NB: A blocking listener of this page holds the load of the first script for ever. The call that follows answers
    //     after the listener was added.
    const hold = () => {
        browser.webRequest.onBeforeRequest.removeListener(hold);
        return new Promise(() => {});
    };
    browser.webRequest.onBeforeRequest.addListener(hold, { urls: [browser.runtime.getURL("s1.js")] }, ["blocking"]);
    await browser.runtime.getPlatformInfo();
    const started = new Promise(resolve =>
        browser.runtime.onMessage.addListener(message => {
            if (message === "started") resolve();
        })
    );
    browser.runtime.sendMessage("go");
    await started;
    parent.postMessage(await browser.runtime.sendMessage("ping"), "*");
})();
