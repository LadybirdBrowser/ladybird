chrome.runtime.onMessage.addListener((request, sender, respond) => {
    if (request !== "bytes") return false;
    Promise.resolve().then(() => respond([3, 5, 7]));
    return true;
});
