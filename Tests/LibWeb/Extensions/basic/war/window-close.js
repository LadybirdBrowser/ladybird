// An extension may close a newly created window before its first page has loaded.
(async () => {
    const { windows } = browser;
    const lines = [];
    for (const options of [{ url: "about:blank" }, {}]) {
        const window = await windows.create(options);
        let listener;
        const removed = new Promise(resolve => {
            listener = id => {
                if (id === window.id) resolve();
            };
            windows.onRemoved.addListener(listener);
        });
        try {
            await windows.remove(window.id);
            await removed;
            const gone = await windows.get(window.id).then(
                () => false,
                () => true
            );
            lines.push(`${options.url ?? "default"}: removed and gone: ${gone}`);
        } catch (error) {
            lines.push(error.message);
            await windows.remove(window.id).catch(() => {});
        } finally {
            windows.onRemoved.removeListener(listener);
        }
    }
    for (const allowScriptsToClose of [true, false, undefined]) {
        const search = `?${crypto.randomUUID()}`;
        const channel = new BroadcastChannel(search);
        let removed;
        try {
            const url = browser.runtime.getURL("war/script-close.html" + search);
            const ready = new Promise(resolve => (channel.onmessage = resolve));
            const created = await windows.create({ url, allowScriptsToClose });
            const { data: length } = await ready;
            lines.push(`history length: ${length}`);
            const closed = new Promise(resolve => {
                removed = id => {
                    if (id === created.id) resolve(true);
                };
                windows.onRemoved.addListener(removed);
                channel.onmessage = () => resolve(false);
            });
            channel.postMessage("close");
            const didClose = await closed;
            lines.push(`allowScriptsToClose ${allowScriptsToClose ?? "default"}: closed after pushState: ${didClose}`);
            if (!didClose) await windows.remove(created.id);
        } catch (error) {
            lines.push(error.message);
        } finally {
            if (removed) windows.onRemoved.removeListener(removed);
            channel.close();
        }
    }
    parent.postMessage(lines, "*");
})();
