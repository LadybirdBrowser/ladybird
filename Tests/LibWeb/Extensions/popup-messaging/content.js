const setting = import(chrome.runtime.getURL("../common/settings.js"))
    .then(module => module.readSetting())
    .catch(error => error.message);

let popup;
const pending = [];
const unanswered = [];
chrome.runtime.onConnect.addListener(port => {
    popup = port;
    port.onDisconnect.addListener(async () => {
        for (const respond of pending) respond(await chrome.runtime.sendMessage("bytes"));
        const answer = await chrome.runtime.sendMessage("bytes");
        window.postMessage({ closed: pending.length, answer }, "*");
    });
    port.postMessage("connected");
});

chrome.runtime.onMessage.addListener((request, sender, respond) => {
    switch (request.action) {
        case "frame":
            respond(location.pathname.split("/").pop());
            break;
        case "sync":
            respond(true);
            break;
        case "late":
            Promise.resolve().then(() => respond(false));
            break;
        case "throw":
            throw new Error("content failure");
        case "reply then throw":
            respond("first");
            throw new Error("after reply");
        case "settings":
            setting.then(respond);
            break;
        case "large":
            respond([Array.from({ length: 300000 }, (_, i) => i % 256)]);
            break;
        case "decline":
            return false;
        case "ignore":
            return;
        case "background": {
            const answer = request.callback
                ? requestWithCallback(done => chrome.runtime.sendMessage(request.message, done))
                : chrome.runtime.sendMessage(request.message);
            answer.then(
                value => respond(String(value)),
                error => respond(error.message)
            );
            break;
        }
        case "never":
            unanswered.push(respond);
            popup.postMessage("waiting");
            break;
        case "hold":
            pending.push(respond);
            popup.postMessage("waiting");
            break;
        case "rows":
            window.postMessage({ rows: request.rows }, "*");
            respond(true);
            break;
    }
    return true;
});

if (window === top) {
    chrome.storage.onChanged.addListener(changes => {
        if (changes.error) window.postMessage({ error: changes.error.newValue }, "*");
    });
}

top.postMessage({ ready: new URL(chrome.runtime.getURL("")).hostname }, "*");
