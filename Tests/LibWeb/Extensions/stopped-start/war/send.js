browser.runtime.sendMessage("message").then(
    answer => parent.postMessage(answer, "*"),
    error => parent.postMessage(error.message, "*")
);
// The browser answers this request after it has handled the message above.
browser.runtime.getPlatformInfo().then(() => parent.postMessage("sent", "*"));
