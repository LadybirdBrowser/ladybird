const title = async () => (await browser.tabs.getCurrent()).title ?? "unavailable";

browser.omnibox.setDefaultSuggestion({ description: "Search the\n   library" });

const enteredOnPage = [];
browser.runtime.onMessage.addListener(message => {
    if (message === "background held") parent.postMessage({ backgroundHeld: true }, "*");
});
browser.omnibox.onInputEntered.addListener(async (text, disposition) => {
    enteredOnPage.push([text, disposition]);
    chrome.omnibox.setDefaultSuggestion({ description: `Last search: ${text}` });
    parent.postMessage({ entered: [text, disposition], title: await title() }, "*");
});
chrome.omnibox.onInputEntered.addListener((text, disposition) => {
    parent.postMessage({ chrome: [text, disposition] }, "*");
});
title().then(initialTitle => parent.postMessage({ initialTitle }, "*"));
addEventListener("message", async event => {
    if (event.data === "leave background origin") {
        localStorage.setItem("leave-origin", "yes");
        parent.postMessage({ redirectReady: true }, "*");
    }
    if (event.data === "hold background load") {
        localStorage.setItem("hold-load", "yes");
        parent.postMessage({ holdReady: true }, "*");
    }
    if (event.data === "read background input")
        parent.postMessage({ backgroundInput: await browser.runtime.sendMessage("entered") }, "*");
    if (event.data === "read page input") parent.postMessage({ pageInput: enteredOnPage }, "*");
});
