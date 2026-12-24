const startup = (async () => {
    try {
        const api = chrome.userScripts;
        const previous = (await api.getScripts()).map(script => script.id).sort();
        if (previous.length) return previous;
        await api.configureWorld({ csp: "script-src 'self' 'unsafe-eval'", messaging: true });
        await api.unregister();
        const common = { matches: ["http://127.0.0.1/run*"], allFrames: true, world: "USER_SCRIPT" };
        await api.register([
            { ...common, id: "first", js: [{ file: "first.js" }], runAt: "document_start" },
            { ...common, id: "second", js: [{ file: "second.js" }], runAt: "document_idle" },
        ]);
        return previous;
    } catch (error) {
        await chrome.runtime.openOptionsPage();
        return "options";
    }
})();

chrome.runtime.onMessage.addListener(async message => {
    if (message !== "status") return "wrong event";
    const result = await startup;
    const options = (await chrome.tabs.query({})).filter(tab => tab.url === chrome.runtime.getURL("options.html"));
    return [result, options.length];
});
chrome.runtime.onUserScriptMessage?.addListener(async (message, sender) => {
    if (message === "fail") throw new Error("failed");
    const answer = await chrome.tabs.sendMessage(sender.tab.id, "tab", { frameId: sender.frameId });
    const port = chrome.tabs.connect(sender.tab.id, { name: "tab", frameId: sender.frameId });
    const response = new Promise(resolve => port.onMessage.addListener(resolve));
    port.postMessage("ping");
    return [message, answer, await response];
});
chrome.runtime.onUserScriptConnect?.addListener(port => {
    port.onMessage.addListener(message => port.postMessage(port.name + " " + message));
});
