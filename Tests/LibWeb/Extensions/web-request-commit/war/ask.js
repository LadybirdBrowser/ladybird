addEventListener("message", async event => {
    parent.postMessage({ answer: await browser.runtime.sendMessage(event.data) }, "*");
});
