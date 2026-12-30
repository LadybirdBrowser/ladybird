const entered = [];
browser.omnibox.onInputEntered.addListener((text, disposition) => entered.push([text, disposition]));
browser.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (message === "entered") sendResponse(entered);
});
