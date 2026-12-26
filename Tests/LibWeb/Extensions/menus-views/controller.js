const { browserAction, menus, runtime, sidebarAction } = browser;
browserAction.onClicked.addListener(() => sidebarAction.open());
runtime.onMessage.addListener(message => {
    if (message === "current-tab") return browser.tabs.getCurrent();
    parent.postMessage(message, "*");
});
addEventListener("message", async ({ data }) => {
    if (data === "prepare-popup") {
        await browserAction.setPopup({ popup: "view.html?popup" });
        parent.postMessage("popup-ready", "*");
    }
});

(async () => {
    for (const id of ["popup", "sidebar", "tab"]) {
        await new Promise(resolve => menus.create({ id, title: id, viewTypes: [id] }, resolve));
    }
    parent.postMessage("ready", "*");
})();
