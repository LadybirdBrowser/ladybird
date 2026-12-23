const permission = { permissions: ["userScripts"] };
const report = value => parent.postMessage([value, typeof browser.userScripts, typeof chrome.userScripts], "*");

browser.permissions.onAdded.addListener(change => report("added " + change.permissions));
browser.permissions.onRemoved.addListener(change => report("removed " + change.permissions));
addEventListener("click", async () => {
    try {
        report(await chrome.permissions.request(permission));
    } catch (error) {
        report(error.message);
    }
});
addEventListener("message", async event => {
    if (event.source === parent && event.data === "remove") {
        await browser.permissions.remove(permission);
        report(await browser.permissions.contains(permission));
    }
});
browser.permissions.request(permission).then(report, () => report("no gesture"));
