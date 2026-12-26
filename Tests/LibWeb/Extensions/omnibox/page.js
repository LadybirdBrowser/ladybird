const title = async () => (await browser.tabs.getCurrent()).title ?? "unavailable";

browser.omnibox.onInputEntered.addListener(async (text, disposition) => {
    parent.postMessage({ entered: [text, disposition], title: await title() }, "*");
});
chrome.omnibox.onInputEntered.addListener((text, disposition) => {
    parent.postMessage({ chrome: [text, disposition] }, "*");
});
title().then(initialTitle => parent.postMessage({ initialTitle }, "*"));
