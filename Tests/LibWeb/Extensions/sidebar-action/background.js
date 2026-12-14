const api = browser.sidebarAction;
const run = async (command, tab) => {
    try {
        await api[command === "menu" ? "open" : command]();
        const open = await api.isOpen({ windowId: tab.windowId });
        await browser.runtime.sendMessage({ background: [command, open] });
    } catch (error) {
        await browser.runtime.sendMessage({ background: error.message });
    }
};
browser.runtime.onMessage.addListener(message => {
    if (message !== "background") return;
    const commands = ["open", "toggle", "close"];
    browser.action.onClicked.addListener(tab => run(commands.shift(), tab));
    browser.menus.onClicked.addListener((info, tab) => run("menu", tab));
    return new Promise(resolve => {
        browser.menus.create({ id: "open", title: "Open sidebar", contexts: ["action"] }, () => {
            api.open().then(
                () => resolve("resolved"),
                error => resolve(error.message)
            );
        });
    });
});
