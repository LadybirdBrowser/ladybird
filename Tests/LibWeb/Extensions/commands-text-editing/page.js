(async () => {
    // Every tab gets a key of its own, so that copies of the extension don't take each other's shortcuts. The letters
    // left out have a meaning of their own with Control, or are in the shortcuts of other test extensions.
    const keys = "DEFGHJKLMNOPQRSW0123456789";
    const key = keys[(await browser.tabs.getCurrent()).id % keys.length];
    const control = (await browser.runtime.getPlatformInfo()).os === "mac" ? "MacCtrl" : "Ctrl";
    browser.commands.onCommand.addListener(name => parent.postMessage(name, "*"));
    await browser.commands.update({ name: "same key", shortcut: `${control}+${key}` });
    await browser.commands.update({ name: "other key", shortcut: `${control}+Shift+${key}` });
    const commands = await browser.commands.getAll();
    parent.postMessage({ key, assigned: commands.every(({ shortcut }) => shortcut) }, "*");
})();
