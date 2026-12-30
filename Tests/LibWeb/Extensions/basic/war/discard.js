addEventListener("message", async ({ data: { url, ids } }) => {
    const { tabs } = browser;
    const [active, first, second] = ids;
    const lines = [];
    const changes = [];
    const removed = [];
    const requests = [];
    browser.webRequest.onBeforeRequest.addListener(details => requests.push(details.url), {
        urls: [`http://${new URL(url).hostname}/*`],
        types: ["main_frame"],
    });
    tabs.onUpdated.addListener((id, change, tab) => changes.push([id, change.discarded, tab.discarded]), {
        properties: ["discarded"],
    });
    tabs.onRemoved.addListener(id => removed.push(id));
    const load = async (id, action) => {
        const loaded = new Promise(resolve => {
            const listener = (tabId, change, tab) => {
                if (tabId !== id || change.status !== "complete" || tab.url !== url) return;
                tabs.onUpdated.removeListener(listener);
                resolve(tab);
            };
            tabs.onUpdated.addListener(listener);
        });
        await action();
        return loaded;
    };
    const run = async (id, code) => (await tabs.executeScript(id, { code }))[0];
    const state = async () => (await Promise.all(ids.map(id => tabs.get(id)))).map(tab => tab.discarded);
    try {
        for (const id of [first, second]) await load(id, () => tabs.update(id, { url }));
        lines.push(`child frames: ${await run(first, "frames.length")}`);
        // A pinned tab and a page another window can still reach must both stay loaded.
        await tabs.update(first, { pinned: true });
        const opened = await run(second, "!!(window.popup = window.open('about:blank'))");
        await tabs.discard([first, second]);
        lines.push(`pinned: ${(await tabs.get(first)).pinned}, popup: ${opened}, discarded: ${await state()}`);
        lines.push(`Chrome blocked: ${await chrome.tabs.discard(first)}, active: ${await chrome.tabs.discard(active)}`);
        await tabs.update(first, { pinned: false });
        // window.closed can already be true while the popup still belongs to the opener's
        // browsing context group. Wait for the browser to remove this particular popup.
        const popup = await run(
            second,
            'window.popup.internals.reportWindowForTesting(JSON.stringify({ tabs: ["this"], current: 0 }))'
        );
        await tabs.remove(JSON.parse(popup).tabs[0]);

        await run(second, "scrollTo(0, 250); sessionStorage.name = 'second'");
        await tabs.update(first, { muted: true, autoDiscardable: false });
        const { documentId } = await browser.webNavigation.getFrame({ tabId: first, frameId: 0 });
        // Let the setup entries finish before the bounded wait for discard starts.
        const prepareHistory = `
            sessionStorage.name = 'first';
            for (let number = 1; number <= 7; ++number)
                history.pushState({ number }, '', location.href);
            internals.flushSessionHistoryTraversalQueue();
        `;
        await run(first, prepareHistory);
        // Discard while the child frame is catching up. Another update can
        // arrive while the browser is saving the page for discard.
        const changeHistory = `
            history.pushState({ number: 8 }, '', location.href);
            scrollTo(0, 350);
            history.replaceState({ number: 42 }, '', location.href);
            setTimeout(() => history.replaceState({ number: 42 }, '', location.href), 0);
        `;
        await run(first, changeHistory);
        await tabs.discard([active, second, first, first]);
        lines.push(`Chrome already discarded: ${await chrome.tabs.discard(second)}`);
        lines.push(`language while discarded: ${await tabs.detectLanguage(second)}`);
        lines.push(`discarded: ${await state()}, requests: ${requests.length}`);
        // Neither traversal has a target. Both tabs still need their documents
        // restored, the first on reload and the second on activation.
        await tabs.goForward(first);
        await tabs.goBack(second);
        lines.push(`no history target: ${await state()}, requests: ${requests.length}`);
        const tab = await tabs.get(first);
        lines.push(`kept: ${tab.url === url}, ${tab.title}, muted: ${tab.mutedInfo.muted}, index: ${tab.index}`);
        lines.push(`removed: ${removed.filter(id => ids.includes(id)).length}`);
        if (!tab.discarded || !(await tabs.get(second)).discarded) return;

        const { webNavigation } = browser;
        lines.push(`frames while unloaded: ${await webNavigation.getAllFrames({ tabId: first })}`);
        lines.push(`old document: ${await webNavigation.getFrame({ documentId })}`);
        const reloaded = await load(first, () => tabs.reload(first));
        lines.push(`reload: ${reloaded.title}, discarded: ${await state()}`);
        lines.push(`frames after reload: ${(await webNavigation.getAllFrames({ tabId: first })).length}`);
        const details = await run(first, "[sessionStorage.name, history.length, history.state?.number]");
        lines.push(`state after reload: ${details}`);
        lines.push(`scroll after reload: ${await run(first, "scrollY")}`);
        // Changing the site's zoom notifies both tabs, even though only one has a renderer.
        await tabs.setZoom(first, 1.25);
        lines.push(`site zoom: ${await tabs.getZoom(first)}, discarded: ${await state()}`);
        const selected = await load(second, () => parent.postMessage({ current: 2 }, "*"));
        lines.push(`selected: ${selected.title}, discarded: ${await state()}`);
        lines.push(`scroll after activation: ${await run(second, "scrollY")}`);
        lines.push(`zoom after activation: ${await tabs.getZoom(second)}`);
        await tabs.setZoom(first, 0);
        lines.push(`other storage: ${await run(second, "sessionStorage.name")}, requests: ${requests.length}`);
        for (const id of [first, second]) {
            const events = changes.filter(([tabId]) => id === tabId).map(([, change, value]) => `${change}/${value}`);
            lines.push(`updates: ${events}`);
        }
        const discarded = await chrome.tabs.discard(first);
        lines.push(`Chrome promise: ${discarded?.id === first}, ${discarded?.discarded}, ${discarded?.url === url}`);
        lines.push(`discard again: ${await state()}`);
        // Selection can arrive before the queued traversal discovers there is no forward entry.
        const restored = await load(first, () =>
            Promise.all([tabs.goForward(first), tabs.update(first, { active: true })])
        );
        lines.push(`activate during forward: ${restored.title}, discarded: ${await state()}`);
        // The child's history can still be changing after the top-level load. A discard
        // during that change may legitimately keep the page loaded.
        await run(first, "internals.flushSessionHistoryTraversalQueue()");
        lines.push(`browser result: ${await tabs.discard(first)}, discarded: ${(await tabs.get(first)).discarded}`);
        const previous = await load(first, () => tabs.goBack(first));
        lines.push(`back: ${previous.title}, ${await run(first, "[sessionStorage.name, history.state?.number]")}`);
        await run(first, "internals.flushSessionHistoryTraversalQueue()");
        const result = await new Promise(resolve => chrome.tabs.discard(first, resolve));
        lines.push(`Chrome callback: ${result?.id === first}, ${result?.discarded}, ${result?.url === url}`);
        if (result?.discarded) {
            // Clear the site's session storage while the tab has no renderer, then activate it.
            await load(first, () => parent.postMessage({ current: 1, clearStorage: true }, "*"));
            const fresh = await run(first, "sessionStorage.loads === '1' && sessionStorage.getItem('name') === null");
            lines.push(`fresh session storage after clear: ${fresh}`);
        }
    } catch (error) {
        lines.push(error.message);
    } finally {
        await tabs.remove([first, second]);
        parent.postMessage(lines, "*");
    }
});
