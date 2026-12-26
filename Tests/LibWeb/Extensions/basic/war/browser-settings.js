const setting = browser.browserSettings.verticalTabs;
const changes = [];
setting.onChange.addListener(details => (details.value = "edited"));
chrome.browserSettings.verticalTabs.onChange.addListener(details => changes.push(details));
addEventListener("message", async event => {
    if (event.source !== parent || event.data !== "read") return;
    const current = await setting.get({});
    parent.postMessage({ current, changes: changes.splice(0) }, "*");
});
parent.postMessage({ ready: true }, "*");
