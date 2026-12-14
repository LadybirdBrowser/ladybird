(async () => {
    const before = await browser.runtime.sendMessage("ping");
    const bFetched = new Promise(resolve => {
        const fetched = () => {
            browser.webRequest.onBeforeRequest.removeListener(fetched);
            resolve({});
        };
        browser.webRequest.onBeforeRequest.addListener(fetched, { urls: [browser.runtime.getURL("c.js")] });
    });
    let sendAfter;
    const after = new Promise(resolve => (sendAfter = resolve));
    // NB: A blocking listener of this page holds the load of the first background script until the second was
    //     fetched, and sends a message while the new background page has not run its scripts yet.
    const hold = () => {
        browser.webRequest.onBeforeRequest.removeListener(hold);
        sendAfter(browser.runtime.sendMessage("ping"));
        return bFetched;
    };
    browser.webRequest.onBeforeRequest.addListener(hold, { urls: [browser.runtime.getURL("a.js")] }, ["blocking"]);
    await browser.runtime.getPlatformInfo();
    localStorage.setItem("stop", "1");
    browser.extension.getBackgroundPage().location.reload();
    parent.postMessage(`before: ${before}; after: ${await after}`, "*");
})();
