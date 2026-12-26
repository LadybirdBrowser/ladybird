(async () => {
    const { tabs, webNavigation } = browser;
    const url = decodeURIComponent(location.hash.slice(1));
    const events = [];
    for (const name of ["onBeforeNavigate", "onCommitted", "onCompleted", "onErrorOccurred"]) {
        webNavigation[name].addListener(details => {
            if (details.url === url) events.push({ tabId: details.tabId, name });
        });
    }
    const tab = await tabs.create({ url, active: false });
    const report = () =>
        parent.postMessage(
            events.filter(event => event.tabId === tab.id).map(event => event.name),
            "*"
        );
    const removed = new Promise(resolve => {
        tabs.onRemoved.addListener(id => {
            if (id === tab.id) resolve();
        });
    });
    const close = new Promise(resolve => addEventListener("message", resolve, { once: true }));
    parent.postMessage("created", "*");
    await close;
    await tabs.remove(tab.id);
    await removed;
    const unblocked = new Promise(resolve => addEventListener("message", resolve, { once: true }));
    report();
    await unblocked;

    // Let another navigation to the same URL complete before checking for late events in the closed tab.
    const completed = new Promise(resolve => {
        webNavigation.onCompleted.addListener(details => {
            if (details.url === url && details.tabId !== tab.id) resolve();
        });
    });
    const next = await tabs.create({ url, active: false });
    await completed;
    await tabs.remove(next.id);
    report();
})();
