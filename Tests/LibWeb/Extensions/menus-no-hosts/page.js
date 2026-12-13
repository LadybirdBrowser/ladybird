// Makes an item for every context. Without host access, a click on it tells which item but not what is on the page.
browser.contextMenus.onClicked.addListener((info, tab) =>
    parent.postMessage({ clickedWithoutHosts: info, tabHasUrl: "url" in tab, tabHasTitle: "title" in tab }, "*")
);
browser.contextMenus.create({ id: "everywhere", title: "Everywhere", contexts: ["all"] }, () =>
    parent.postMessage({ ready: true }, "*")
);
