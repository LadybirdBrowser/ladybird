// Has no permission to block, so a blocking listener throws, and what a listener that only sees the event answers
// changes nothing.
let addResult = "added";
try {
    browser.webRequest.onAuthRequired.addListener(() => {}, { urls: ["<all_urls>"] }, ["blocking"]);
} catch (error) {
    addResult = `${error.constructor.name}: ${error.message}`;
}
const seen = [];
browser.webRequest.onAuthRequired.addListener(
    details => {
        seen.push(new URL(details.url).pathname.split("/").pop());
        return { cancel: true, authCredentials: { username: "user", password: "wrong" } };
    },
    { urls: ["*://*.authrequired.localhost/*"] }
);

browser.runtime.onMessage.addListener(token => {
    const count = seen.filter(name => name.endsWith(token)).length;
    return Promise.resolve([
        `no blocking: blocking listener ${addResult}`,
        `no blocking: ${count} onAuthRequired events`,
    ]);
});
