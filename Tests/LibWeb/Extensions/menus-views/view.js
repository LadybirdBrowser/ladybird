(async () => {
    const { menus, runtime } = browser;
    const view = location.search.slice(1);
    const shown = new Promise(resolve => {
        menus.onShown.addListener((info, tab) => {
            if (info.viewType === view && info.menuIds.includes(view))
                resolve([info.viewType, info.menuIds, tab == null]);
        });
    });
    const clicked = new Promise(resolve => {
        menus.onClicked.addListener((info, tab) => {
            if (info.viewType === view && info.menuItemId === view)
                resolve([info.viewType, info.menuItemId, tab == null]);
        });
    });
    const items = JSON.parse(await internals.extensionMenuItemsForTesting("{}"));
    const result = { view, titles: items.map(item => item.title) };
    if (items.length) {
        result.shown = await shown;
        const error = await internals.extensionMenuItemClickForTesting(items[0].id);
        result.clicked = error || (await clicked);
    }
    if (result.view === "sidebar") {
        try {
            result.overrides = await testOverrides();
        } catch (error) {
            result.overrides = [error.message];
        }
    }
    await runtime.sendMessage(result);
})();
