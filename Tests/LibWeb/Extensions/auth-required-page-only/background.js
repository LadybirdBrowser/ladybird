// Has the host permission for the page of the test only, not for the other host that the page fetches from, so it
// never learns of the requests for authentication of that host.
const seen = [];
browser.webRequest.onAuthRequired.addListener(
    details => {
        if (new URL(details.url).hostname !== "api.authrequired.localhost")
            seen.push(new URL(details.url).pathname.split("/").pop());
    },
    { urls: ["<all_urls>"] },
    ["blocking"]
);

browser.runtime.onMessage.addListener(token => {
    const count = seen.filter(name => name.endsWith(token)).length;
    return Promise.resolve([`page only: ${count} onAuthRequired events of the other host`]);
});
