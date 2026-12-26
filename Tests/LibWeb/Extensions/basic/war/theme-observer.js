// Reading the theme and observing changes require no permission.
(async () => {
    const { theme } = browser;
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
    addEventListener("message", async () => {
        const current = await theme.getCurrent();
        theme.onUpdated.removeListener(changed);
        parent.postMessage(
            { final: [`reader saw: ${changes.join(", ")}`, `after unload: ${JSON.stringify(current)}`] },
            "*"
        );
    });
    parent.postMessage({ initial }, "*");
})();
