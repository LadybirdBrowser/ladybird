// Opens a page of the extension in a tab, and reports what the messages of that page and of the background page tell of
// their sender.
(async () => {
    // NB: Other copies of the test may run at the same time, so the messages name the copy they are for.
    const id = crypto.randomUUID();
    const lines = [];
    const senderOf = kind =>
        new Promise(resolve =>
            browser.runtime.onMessage.addListener((message, sender) => {
                if (message.kind === kind && message.id === id) resolve(sender);
            })
        );

    const fromTab = senderOf("sender tab target");
    const tab = await browser.tabs.create({
        url: browser.runtime.getURL(`war/sender-tab-target.html#${id}`),
        active: false,
    });
    const sender = await fromTab;
    const [context] = await browser.runtime.getContexts({ tabIds: [tab.id] });
    lines.push(
        `page in a tab: tab ${sender.tab?.id === tab.id}, frameId ${sender.frameId}, url ${new URL(sender.url).pathname}, origin ${sender.origin === location.origin}, windowId ${sender.windowId === tab.windowId}`
    );
    lines.push(`tab document matches context: ${sender.documentId === context.documentId}`);
    await browser.tabs.remove(tab.id);

    const fromBackground = senderOf("sent back");
    await browser.runtime.sendMessage({ kind: "send back", id });
    const back = await fromBackground;
    lines.push(
        `background page: tab ${typeof back.tab}, frameId ${typeof back.frameId}, origin ${back.origin === location.origin}, windowId ${typeof back.windowId}`
    );
    const [background] = await browser.runtime.getContexts({ contextTypes: ["BACKGROUND"] });
    lines.push(`background document matches context: ${back.documentId === background.documentId}`);
    lines.push(`sender lifecycle: tab ${sender.documentLifecycle}, background ${back.documentLifecycle}`);
    parent.postMessage(lines, "*");
})();
