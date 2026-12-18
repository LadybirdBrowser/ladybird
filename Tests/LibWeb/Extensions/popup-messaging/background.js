chrome.runtime.onMessage.addListener((request, sender, respond) => {
    if (request === "throw") throw new Error("background failure");
    if (request !== "bytes") return false;
    Promise.resolve().then(() => respond([3, 5, 7]));
    return true;
});
