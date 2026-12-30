browser.runtime.onMessage.addListener(async (message, sender) => {
    if (message === "reply" || message === "promise" || message === "filtered")
        return browser.tabs.sendMessage(sender.tab.id, message, { frameId: sender.frameId });
    if (message === "inject") {
        const [injection] = await browser.scripting.executeScript({
            target: { tabId: sender.tab.id, frameIds: [sender.frameId] },
            func: () => ({ data: cloneInto({ n: 3 }, window) }),
        });
        return injection.result;
    }
    if (message === "legacy")
        return browser.tabs.executeScript(sender.tab.id, {
            frameId: sender.frameId,
            code: "({ data: cloneInto({ n: 4 }, window) })",
        });
    return message;
});
