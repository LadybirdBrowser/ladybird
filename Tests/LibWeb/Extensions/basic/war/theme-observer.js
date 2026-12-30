// Reading the theme and observing changes require no permission.
(async () => {
    const { theme } = browser;
    if (location.search) {
        const color = promise =>
            promise.then(
                theme => theme.colors?.frame ?? "-",
                error => error.message
            );
        const implicit = color(theme.getCurrent());
        const relative = color(theme.getCurrent(browser.windows.WINDOW_ID_CURRENT));
        // A request naming a known window can finish while both calls above wait for placement.
        await theme.getCurrent(Number(location.search.slice(1)));
        const state = promise => Promise.race([promise, "pending"]);
        opener.postMessage({ before: [await state(implicit), await state(relative)] }, "*");
        opener.postMessage({ after: [await implicit, await relative] }, "*");
        window.close();
        return;
    }
    const { windowId } = await browser.tabs.getCurrent();
    const changes = [];
    const changed = ({ theme, windowId }) =>
        changes.push(`${windowId === undefined ? "global" : "window"} ${theme.colors?.frame ?? "reset"}`);
    theme.onUpdated.addListener(changed);
    const initial = [
        `reader: update ${typeof theme.update}, reset ${typeof theme.reset}, listening ${theme.onUpdated.hasListener(changed)}`,
        `default: ${JSON.stringify(await theme.getCurrent())}`,
        `chrome.theme.getCurrent(window): ${JSON.stringify(await chrome.theme.getCurrent(windowId))}`,
    ];
    try {
        await theme.getCurrent(999999999);
    } catch (error) {
        initial.push(`unknown window: ${error.message}`);
    }
    addEventListener("message", async ({ data }) => {
        if (data === "open") {
            const url = browser.runtime.getURL(`war/theme-observer.html?${windowId}`);
            const created = details => {
                if (details.url !== url) return;
                browser.webNavigation.onCreatedNavigationTarget.removeListener(created);
                parent.postMessage({ tabId: details.tabId }, "*");
            };
            browser.webNavigation.onCreatedNavigationTarget.addListener(created);
            window.open(url);
            return;
        }
        if (data.before || data.after) {
            parent.postMessage(data, "*");
            return;
        }
        if (data !== "unloaded") return;
        const current = await theme.getCurrent();
        theme.onUpdated.removeListener(changed);
        parent.postMessage(
            { final: [`reader saw: ${changes.join(", ")}`, `after unload: ${JSON.stringify(current)}`] },
            "*"
        );
    });
    parent.postMessage({ initial }, "*");
})();
