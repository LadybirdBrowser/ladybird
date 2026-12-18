if (typeof importScripts === "function") importScripts("cases.js");

api.runtime.onConnect.addListener(listen);
api.runtime.onMessage.addListener((value, sender, respond) => {
    if (value?.response) return respondToSample(value, respond);
    if (value?.run) {
        const tab = sender.tab.id;
        const send = (message, ...args) => api.tabs.sendMessage(tab, message, {}, ...args);
        (async () => {
            const rows = await exercise("tabs", send);
            rows.push(...(await exercisePort("tabs.connect", api.tabs.connect(tab, { name: "clone" }))));
            rows.push(...(await exercise("sendResponse", send, true)));
            rows.push(...(await exercise("promise", send, true)));
            respond(rows);
        })().catch(error => respond([String(error)]));
    } else {
        describe(value).then(respond);
    }
    return true;
});
