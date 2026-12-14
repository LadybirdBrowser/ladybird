(async () => {
    parent.postMessage(await browser.runtime.sendMessage("go"), "*");
})();
