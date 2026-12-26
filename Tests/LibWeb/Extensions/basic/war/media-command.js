(async () => {
    const current = await browser.tabs.getCurrent();
    browser.commands.onCommand.addListener((name, tab) => {
        if (tab.id === current.id) parent.postMessage({ command: name }, "*");
    });
    const [command] = await browser.commands.getAll();
    parent.postMessage({ shortcut: command.shortcut }, "*");
})();
