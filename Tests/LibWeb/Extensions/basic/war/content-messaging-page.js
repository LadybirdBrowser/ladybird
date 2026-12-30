// Sends messages with tabs.sendMessage() to the content scripts in the tab that the page that embeds this one names,
// and reports the answers.
addEventListener("message", async event => {
    const { tabId, documentId, oldDocumentId } = event.data;
    const lines = [];
    const send = (...args) => describe(browser.tabs.sendMessage(tabId, ...args));

    const rejected = async (...args) => {
        try {
            await browser.tabs.sendMessage(...args);
            return false;
        } catch (error) {
            return error instanceof TypeError;
        }
    };
    const message = { answerFrom: "top" };
    lines.push(`missing message: ${await rejected(tabId)}`);
    lines.push(`string tab ID: ${await rejected(String(tabId), message)}`);
    lines.push(`misspelled frame: ${await rejected(tabId, message, { frameID: 1 })}`);
    lines.push(`non-finite frame: ${await rejected(tabId, message, { frameId: NaN })}`);
    lines.push(`Map as options: ${await rejected(tabId, message, new Map())}`);
    lines.push(`extra options: ${await rejected(tabId, message, {}, { frameId: 1 })}`);

    lines.push(`to the top frame: ${await send(message, { frameId: 0 }, null)}`);
    lines.push(`to the frame: ${await send({ answerFrom: "frame" })}`);
    lines.push(`to the frame, only to frame 0: ${await send({ answerFrom: "frame" }, { frameId: 0 })}`);
    lines.push(
        `to the frame's document: ${await send({ answerFrom: "frame" }, { documentId: documentId.toLowerCase() })}`
    );
    lines.push(`to the frame's document, answered by top: ${await send({ answerFrom: "top" }, { documentId })}`);
    lines.push(`to the frame's document in frame 0: ${await send("hello", { documentId, frameId: 0 })}`);
    lines.push(`to the replaced document: ${await send({ answerFrom: "frame" }, { documentId: oldDocumentId })}`);
    lines.push(`to an empty document ID: ${await send(message, { documentId: "" })}`);
    const ownTab = await browser.tabs.getCurrent();
    const toOwnTab = ownTab ? await describe(browser.tabs.sendMessage(ownTab.id, "hello")) : "not in a tab";
    lines.push(`to a tab without content scripts: ${toOwnTab}`);
    lines.push(`to no tab: ${await describe(browser.tabs.sendMessage(2 ** 50, "hello"))}`);

    const port = browser.tabs.connect(tabId, { name: "to the top frame", frameId: 0 });
    const answer = new Promise(resolve => port.onMessage.addListener(resolve));
    port.postMessage("hello");
    lines.push(`port to the top frame: ${JSON.stringify(await answer)}`);
    port.disconnect();
    const askDocument = async documentId => {
        const port = browser.tabs.connect(tabId, { documentId });
        const answer = new Promise(resolve => {
            port.onMessage.addListener(message => resolve(message.answer));
            port.onDisconnect.addListener(() => resolve(port.error?.message));
        });
        port.postMessage("hello");
        const result = await answer;
        port.disconnect();
        return result;
    };
    lines.push(`port to a document: ${await askDocument(documentId)}`);
    lines.push(`port to an empty document ID: ${await askDocument("")}`);

    const missing = browser.tabs.connect(tabId, { documentId: "A", frameId: 0 });
    await new Promise(resolve => missing.onDisconnect.addListener(resolve));
    lines.push(`port to a missing document: ${missing.error?.message}`);
    if (ownTab) {
        const nowhere = browser.tabs.connect(ownTab.id);
        await new Promise(resolve => nowhere.onDisconnect.addListener(resolve));
        lines.push(`port to a tab without content scripts: ${nowhere.error?.message}`);
    }
    event.source.postMessage(lines, "*");
});
