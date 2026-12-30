addEventListener("message", async ({ data: { url, id, key } }) => {
    const { tabs } = browser;
    const lines = [];
    const run = async code => (await tabs.executeScript(id, { code }))[0];
    try {
        await loadTab(id, url, () => tabs.update(id, { url }));
        await run(`history.pushState({ number: 0 }, "", location.href)`);
        const discarded = [];
        for (let i = 0; i < 3; ++i) {
            // A message loop isn't throttled in a background tab, unlike a timer.
            await run(`
                const { port1, port2 } = new MessageChannel();
                let changes = 0;
                let last = 0;
                port1.onmessage = () => {
                    if (performance.now() - last >= 1) {
                        history.replaceState({ number: ++changes }, "", location.href);
                        last = performance.now();
                    }
                    if (changes < 10) port2.postMessage(null);
                };
                port1.onmessage();
            `);
            await tabs.discard(id);
            discarded.push((await tabs.get(id)).discarded);
            await loadTab(id, url, () => tabs.reload(id));
        }
        lines.push(`discarded: ${discarded}`);
        lines.push(`after reload: ${await run("[history.length, history.state?.number > 0]")}`);

        // Ask the UI to wait for each competing action before it agrees to discard. Otherwise the browser
        // can finish discarding the page before it even hears about the action.
        const report = { window: key, tabs: ["this", id], current: 0, handleDiscards: true };
        JSON.parse(await internals.reportWindowForTesting(JSON.stringify(report)));

        // Going back takes precedence over a discard that isn't done yet.
        await duringDiscard(id, () => tabs.goBack(id));
        lines.push(`discarded while going back: ${(await tabs.get(id)).discarded}`);
        await run("internals.flushSessionHistoryTraversalQueue()");
        lines.push(`after going back: ${await run("JSON.stringify(history.state)")}`);
        // So do following a link, and closing the tab.
        const next = `${url}?next`;
        await duringDiscard(id, () => loadTab(id, next, () => run(`location.href = "${next}"`)));
        lines.push(`followed a link: ${await run(`location.search`)}`);
        await run(`document.body.append(document.createElement("iframe"))`);
        await duringDiscard(id, () => tabs.remove(id));
        lines.push(`closed: ${(await tabs.query({})).every(tab => tab.id !== id)}`);
    } catch (error) {
        lines.push(error.message);
    } finally {
        await tabs.remove(id).catch(() => {});
        parent.postMessage(lines, "*");
    }
});
