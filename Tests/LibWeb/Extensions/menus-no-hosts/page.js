// Makes an item for every context. Without host access, a click on it tells which item but not what is on the page.
browser.contextMenus.onClicked.addListener((info, tab) =>
    parent.postMessage({ clickedWithoutHosts: info, tabHasUrl: "url" in tab, tabHasTitle: "title" in tab }, "*")
);
browser.contextMenus.create({ id: "everywhere", title: "Everywhere", contexts: ["all"] }, async () => {
    const lines = await browser.runtime.sendMessage("check onclick");
    parent.postMessage({ ready: true, lines }, "*");
});
