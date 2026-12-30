addEventListener("message", async ({ data: { url, id, key } }) => {
    const { tabs } = browser;
    const lines = [];
    const load = async (action, target = url) => {
        const loaded = new Promise(resolve => {
            tabs.onUpdated.addListener(function listener(tabId, change, tab) {
                if (tabId !== id || tab.url !== target || change.status !== "complete") return;
                tabs.onUpdated.removeListener(listener);
                resolve();
            });
        });
        await action();
        await loaded;
    };
    const run = async code => (await tabs.executeScript(id, { code }))[0];
    try {
        await load(() => tabs.update(id, { url }));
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
            await load(() => tabs.reload(id));
        }
        lines.push(`discarded: ${discarded}`);
        lines.push(`after reload: ${await run("[history.length, history.state?.number > 0]")}`);

        // Ask the UI to wait for each competing action before it agrees to discard. Otherwise the browser
        // can finish discarding the page before it even hears about the action.
        const report = { window: key, tabs: ["this", id], current: 0, handleDiscards: true };
        JSON.parse(await internals.reportWindowForTesting(JSON.stringify(report)));
        const duringDiscard = async action => {
            const done = tabs.discard(id);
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
        };

        // Going back takes precedence over a discard that isn't done yet.
        await duringDiscard(() => tabs.goBack(id));
        lines.push(`discarded while going back: ${(await tabs.get(id)).discarded}`);
        await run("internals.flushSessionHistoryTraversalQueue()");
        lines.push(`after going back: ${await run("JSON.stringify(history.state)")}`);
        // So do following a link, and closing the tab.
        const next = `${url}?next`;
        await duringDiscard(() => load(() => run(`location.href = "${next}"`), next));
        lines.push(`followed a link: ${await run(`location.search`)}`);
        await run(`document.body.append(document.createElement("iframe"))`);
        await duringDiscard(() => tabs.remove(id));
        lines.push(`closed: ${(await tabs.query({})).every(tab => tab.id !== id)}`);
    } catch (error) {
        lines.push(error.message);
    } finally {
        await tabs.remove(id).catch(() => {});
        parent.postMessage(lines, "*");
    }
});
