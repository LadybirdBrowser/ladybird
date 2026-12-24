chrome.runtime.onMessage.addListener(async message => message + " reply");
chrome.runtime.onConnect.addListener(port => {
    port.onMessage.addListener(message => port.postMessage(port.name + " " + message));
});
(async () => {
    const port = chrome.runtime.connect({ name: "user" });
    const response = new Promise(resolve => port.onMessage.addListener(resolve));
    port.postMessage("ping");
    const messages = await chrome.runtime.sendMessage(shared);
    const error = await new Promise(resolve =>
        chrome.runtime.sendMessage("fail", () => resolve(chrome.runtime.lastError?.message))
    );
    document.body.dataset.result = JSON.stringify([messages, await response, error]);
})().catch(error => {
    document.body.dataset.result = JSON.stringify(String(error));
});
