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
    parent.postMessage(lines, "*");
})();
