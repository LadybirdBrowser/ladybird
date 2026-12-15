// Keeps the names of the headers that each request of the test goes out with, as another extension sees them.
const seen = new Map();
const nameOf = url => new URL(url).pathname.split("/").pop();
const record = (name, line) => {
    if (!seen.has(name)) seen.set(name, []);
    seen.get(name).push(line);
};
const names = headers =>
    headers
        .map(header => header.name.toLowerCase())
        .filter(name => name === "authorization" || name === "content-type")
        .join(",") || "-";

browser.webRequest.onBeforeSendHeaders.addListener(
    details => record(nameOf(details.url), `onBeforeSendHeaders ${names(details.requestHeaders)}`),
    { urls: ["*://*.authrequired.localhost/*"] },
    ["requestHeaders"]
);
browser.webRequest.onSendHeaders.addListener(
    details => record(nameOf(details.url), `onSendHeaders ${names(details.requestHeaders)}`),
    { urls: ["*://*.authrequired.localhost/*"] },
    ["requestHeaders"]
);

browser.runtime.onMessage.addListener(token => {
    const lines = [];
    for (const [name, events] of seen) {
        if (name.endsWith(token)) lines.push(`${name.slice(0, -token.length - 1)}: ${events.join("; ")}`);
    }
    return Promise.resolve(lines);
});
