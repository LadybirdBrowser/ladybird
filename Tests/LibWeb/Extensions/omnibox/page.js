const title = async () => (await browser.tabs.getCurrent()).title ?? "unavailable";

browser.omnibox.setDefaultSuggestion({ description: "Search the\n   library" });

const enteredOnPage = [];
browser.runtime.onMessage.addListener(message => {
    if (message === "background held") parent.postMessage({ backgroundHeld: true }, "*");
});
const events = [];
let previous;
browser.omnibox.onInputStarted.addListener(() => events.push("start"));
chrome.omnibox.onInputChanged.addListener(async (text, suggest) => {
    events.push(text);
    if (text === "a") {
        suggest([
            { content: "a", description: "Already typed" },
            { content: "alpha", description: "First" },
        ]);
    } else if (text === "ab") {
        suggest([{ content: "abc", description: "Next" }]);
        await browser.tabs.getCurrent();
        suggest([{ content: "abcd", description: "Even\nmore", deletable: true }]);
    } else if (text === "many") {
        suggest(Array.from({ length: 20 }, (_, i) => ({ content: String(i), description: "Book " + i })));
    } else if (text === "pick") {
        suggest([{ content: "One  two\nthree", description: "Pick\n  this" }]);
    }
    previous?.([{ content: "stale", description: "Previous query" }]);
    previous = suggest;
    // The title request follows the calls to suggest() into the Hub.
    parent.postMessage({ changed: events.splice(0), title: await title() }, "*");
});
browser.omnibox.onDeleteSuggestion.addListener(description => parent.postMessage({ deleted: description }, "*"));
browser.omnibox.onInputCancelled.addListener(async () => {
    previous?.([{ content: "late", description: "After cancel" }]);
    parent.postMessage({ cancelled: true, title: await title() }, "*");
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
    if (event.data === "read background changes")
        parent.postMessage({ backgroundChanges: await browser.runtime.sendMessage("changed") }, "*");
    if (event.data === "read page input") parent.postMessage({ pageInput: enteredOnPage }, "*");
});
