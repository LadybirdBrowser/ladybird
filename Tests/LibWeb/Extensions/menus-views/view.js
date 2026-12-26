(async () => {
    const { menus, runtime } = browser;
    const shown = new Promise(resolve => {
        menus.onShown.addListener((info, tab) => resolve([info.viewType, info.menuIds, tab == null]));
    });
    const clicked = new Promise(resolve => {
        menus.onClicked.addListener((info, tab) => resolve([info.viewType, info.menuItemId, tab == null]));
    });
    const items = JSON.parse(await internals.extensionMenuItemsForTesting("{}"));
    const result = { view: location.search.slice(1), titles: items.map(item => item.title) };
    if (items.length) {
        result.shown = await shown;
        const error = await internals.extensionMenuItemClickForTesting(items[0].id);
        result.clicked = error || (await clicked);
    }
    await runtime.sendMessage(result);
})();
