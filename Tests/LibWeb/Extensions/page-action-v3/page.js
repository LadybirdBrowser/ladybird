async function test() {
    const { pageAction, tabs } = browser;
    const lines = [`action: ${typeof browser.action}, pageAction: ${typeof pageAction}`];
    if (!pageAction) return { lines };

    const { id: tabId } = await tabs.getCurrent();
    const shown = tabId => pageAction.isShown({ tabId });
    const loaded = url =>
        new Promise(resolve => {
            const listener = (id, change, tab) => {
                if (tab.url !== url || change.status !== "complete") return;
                tabs.onUpdated.removeListener(listener);
                resolve();
            };
            tabs.onUpdated.addListener(listener);
        });
    const url = browser.runtime.getURL("page.html?first");
    const first = loaded(url);
    const other = await tabs.create({ url, active: false });
    try {
        await first;
        lines.push(`initially: ${await shown(tabId)}, ${await shown(other.id)}`);
        await pageAction.show(other.id);
        lines.push(`second tab shown: ${await shown(tabId)}, ${await shown(other.id)}`);
        const next = browser.runtime.getURL("page.html?next");
        const navigated = loaded(next);
        await tabs.update(other.id, { url: next });
        await navigated;
        lines.push(`after navigation: ${await shown(other.id)}`);
    } finally {
        await tabs.remove(other.id);
    }

    await pageAction.show(tabId);
    for (const context of ["action", "page_action"]) {
        await new Promise(resolve =>
            browser.menus.create({ id: context, title: context, contexts: [context] }, resolve)
        );
    }
    const key = String.fromCharCode(65 + (tabId % 26));
    pageAction.onClicked.addListener(tab => parent.postMessage({ clicked: tab.id === tabId }, "*"));
    await browser.commands.update({ name: "_execute_page_action", shortcut: `Alt+${key}` });
    return { lines, key };
}

if (!location.search) test().then(result => parent.postMessage(result, "*"));
