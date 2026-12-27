// Both the tab ID and the callback are optional. A null callback must not turn
// the first argument into a tab ID.
(async () => {
    const { tabs } = browser;
    if (location.hash === "#reloaded") {
        opener.postMessage("reloaded", "*");
        return;
    }
    const { id } = await tabs.getCurrent();
    try {
        await tabs.setZoomSettings({ scope: "per-tab" }, null);
        await tabs.setZoom(1.25, null);
        const zoom = await tabs.getZoom(id);
        const { scope } = await tabs.getZoomSettings(id);
        opener.postMessage(`zoom of this tab: ${zoom} (${scope})`, "*");
        await tabs.setZoom(0, null);
    } catch (error) {
        opener.postMessage(error.message, "*");
    }
    history.replaceState(null, "", "#reloaded");
    try {
        await tabs.reload({ bypassCache: true }, null);
    } catch (error) {
        opener.postMessage(error.message, "*");
    }
})();
