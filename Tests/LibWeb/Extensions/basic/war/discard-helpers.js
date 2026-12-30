async function loadTab(id, url, action) {
    const loaded = new Promise(resolve => {
        browser.tabs.onUpdated.addListener(function listener(tabId, change, tab) {
            if (tabId !== id || tab.url !== url || change.status !== "complete") return;
            browser.tabs.onUpdated.removeListener(listener);
            resolve();
        });
    });
    await action();
    await loaded;
}

async function duringDiscard(id, action) {
    const done = browser.tabs.discard(id);
    const pending = await Promise.race([internals.windowRequestForTesting(), done]);
    if (!pending) throw new Error("Discard finished without asking the UI");
    const request = JSON.parse(pending);
    if (request.kind !== "discard" || request.tab !== id) throw new Error(`Unexpected request: ${pending}`);
    try {
        await action();
    } finally {
        const error = await internals.answerWindowRequestForTesting(JSON.stringify({ id: request.id }));
        if (error) throw new Error(error);
    }
    await done;
}
