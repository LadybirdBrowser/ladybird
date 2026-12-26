(async () => {
    const { tabs, webNavigation } = browser;
    const url = decodeURIComponent(location.hash.slice(1));
    const events = [];
    for (const name of ["onBeforeNavigate", "onCommitted", "onCompleted", "onErrorOccurred"]) {
        webNavigation[name].addListener(details => {
            if (details.url === url) events.push(name);
        });
    }
    const tab = await tabs.create({ url, active: false });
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
    parent.postMessage(events, "*");
})();
