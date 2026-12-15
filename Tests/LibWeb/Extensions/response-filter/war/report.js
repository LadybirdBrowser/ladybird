// Answers each name that the test page posts with the lines that the background page kept for it.
addEventListener("message", event =>
    browser.runtime.sendMessage(event.data).then(lines => parent.postMessage(lines, "*"))
);
parent.postMessage("ready", "*");
