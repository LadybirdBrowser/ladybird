// A nonpersistent background page can go away while its menu items are still there.
browser.runtime.onMessage.addListener(message => {
    if (message !== "check onclick") return;
    return checkOnclick();
});

async function checkOnclick() {
    const lines = [];
    const onclick = () => {};
    try {
        browser.contextMenus.create({ id: "callback", title: "Callback", visible: false, onclick });
        lines.push("create accepted onclick");
    } catch (error) {
        lines.push(error.message);
    }
    try {
        await browser.contextMenus.update("everywhere", { onclick });
        lines.push("update accepted onclick");
    } catch (error) {
        lines.push(error.message);
    }
    return lines;
}
