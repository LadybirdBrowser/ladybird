const setting = browser.browserSettings.newTabPageOverride;
setting.onChange.addListener(change => parent.postMessage({ change }, "*"));
setting.get({}).then(initial => parent.postMessage({ initial }, "*"));
addEventListener("message", async event => {
    if (event.source !== parent || event.data !== "open window") return;
    const created = await browser.windows.create();
    parent.postMessage({ tabId: created.tabs[0].id }, "*");
});
