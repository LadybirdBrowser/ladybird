// Gives the tab of the test that framed this page the popup that loads the image in the fragment of this page, and gets
// the query of this page.
(async () => {
    const tab = await browser.tabs.getCurrent();
    const popup = `../popup/loading-popup.html${location.search}${location.hash}`;
    await browser.browserAction.setPopup({ popup, tabId: tab.id });
    parent.postMessage({ ready: true }, "*");
})();

// Has the popup close itself once the test asks, as nothing else closes it before the next test in the tab.
addEventListener("message", event => {
    if (event.data === "close popup") new BroadcastChannel(`loading-popup${location.hash}`).postMessage("close");
});
