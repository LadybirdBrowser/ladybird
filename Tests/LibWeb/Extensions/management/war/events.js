for (const name of ["onInstalled", "onUninstalled", "onDisabled", "onEnabled"]) {
    browser.management[name].addListener(info => info.permissions.push("changed"));
    browser.management[name].addListener(info => parent.postMessage({ name, info }, "*"));
}
chrome.management.onUninstalled.addListener(id => parent.postMessage({ uninstalled: id }, "*"));
addEventListener("message", async ({ data: id }) => {
    const all = await browser.management.getAll();
    parent.postMessage({ listed: all.find(item => item.id === id) ?? null }, "*");
});
parent.postMessage({ ready: true }, "*");
