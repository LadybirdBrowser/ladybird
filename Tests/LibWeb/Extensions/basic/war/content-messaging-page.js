// Sends messages with tabs.sendMessage() to the content scripts in the tab that the page that embeds this one names,
// and reports the answers.
addEventListener("message", async event => {
    const { tabId } = event.data;
    const lines = [];
    const describe = async promise => {
        try {
            return JSON.stringify(await promise);
        } catch (error) {
            return `error: ${error.message}`;
        }
    };
    const send = (...args) => describe(browser.tabs.sendMessage(tabId, ...args));

    lines.push(`to the top frame: ${await send({ answerFrom: "top" })}`);
    lines.push(`to the frame: ${await send({ answerFrom: "frame" })}`);
    lines.push(`to the frame, only to frame 0: ${await send({ answerFrom: "frame" }, { frameId: 0 })}`);
    const ownTab = await browser.tabs.getCurrent();
    const toOwnTab = ownTab ? await describe(browser.tabs.sendMessage(ownTab.id, "hello")) : "not in a tab";
    lines.push(`to a tab without content scripts: ${toOwnTab}`);
    lines.push(`to no tab: ${await describe(browser.tabs.sendMessage(2 ** 50, "hello"))}`);

    const port = browser.tabs.connect(tabId, { name: "to the top frame", frameId: 0 });
    const answer = new Promise(resolve => port.onMessage.addListener(resolve));
    port.postMessage("hello");
    lines.push(`port to the top frame: ${JSON.stringify(await answer)}`);
    port.disconnect();
    const toDocument = browser.tabs.connect(tabId, { documentId: "A", frameId: 0 });
    await new Promise(resolve => toDocument.onDisconnect.addListener(resolve));
    lines.push(`port to a document: ${toDocument.error?.message}`);
    if (ownTab) {
        const nowhere = browser.tabs.connect(ownTab.id);
        await new Promise(resolve => nowhere.onDisconnect.addListener(resolve));
        lines.push(`port to a tab without content scripts: ${nowhere.error?.message}`);
    }
    event.source.postMessage(lines, "*");
});
