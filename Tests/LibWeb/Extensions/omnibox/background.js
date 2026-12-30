if (localStorage.getItem("leave-origin") === "yes") {
    localStorage.removeItem("leave-origin");
    location.replace("about:blank");
}
if (localStorage.getItem("hold-load") === "yes") {
    localStorage.removeItem("hold-load");
    browser.webRequest.onBeforeRequest.addListener(
        () => {
            browser.runtime.sendMessage("background held");
            return new Promise(() => {});
        },
        { urls: [browser.runtime.getURL("late.js")] },
        ["blocking"]
    );
}

const entered = [];
const changed = [];
browser.omnibox.onInputStarted.addListener(() => changed.push("start"));
browser.omnibox.onInputChanged.addListener(text => changed.push(text));
browser.omnibox.onInputCancelled.addListener(() => changed.push("cancelled"));
browser.omnibox.onInputEntered.addListener((text, disposition) => {
    entered.push([text, disposition]);
    changed.push(`entered:${text}`);
});
browser.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (message === "entered") sendResponse(entered);
    if (message === "changed") sendResponse(changed);
});
