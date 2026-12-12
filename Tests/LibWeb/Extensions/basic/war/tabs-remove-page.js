// A page in a tab removes its own tab and one whose page has a beforeunload handler, and hears the answer before its
// tab closes.
(async () => {
    const id = `?${crypto.randomUUID()}`;
    const channel = new BroadcastChannel(id);
    const next = () => new Promise(resolve => (channel.onmessage = event => resolve(event.data)));
    const tabURL = hash => browser.runtime.getURL(`war/tabs-remove-tab.html${id}#${hash}`);
    const ready = next();
    const guarded = await browser.tabs.create({ url: tabURL("guarded"), active: false });
    await ready;
    const answer = next();
    await browser.tabs.create({ url: tabURL(`remover,${guarded.id}`), active: false });
    parent.postMessage([`answer of the page whose tab was removed: ${await answer}`], "*");
})();
