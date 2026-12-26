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
    const lines = [`answer of the page whose tab was removed: ${await answer}`];

    // For other tabs the removal event should have arrived when the call resolves.
    const { tabs } = browser;
    const removed = new Set();
    tabs.onRemoved.addListener(id => removed.add(id));
    const create = async () => (await tabs.create({ url: "about:blank", active: false })).id;
    const gone = id =>
        tabs.get(id).then(
            () => false,
            () => true
        );
    const one = await create();
    await tabs.remove(one);
    lines.push(`single: event ${removed.has(one)}, gone ${await gone(one)}`);
    const two = [await create(), await create()];
    await tabs.remove(two);
    lines.push(`multiple: events ${two.every(id => removed.has(id))}, gone ${await Promise.all(two.map(gone))}`);
    parent.postMessage(lines, "*");
})();
