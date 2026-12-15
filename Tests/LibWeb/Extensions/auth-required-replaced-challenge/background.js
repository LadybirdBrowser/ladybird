// Replaces the challenge of each 401 of the test in onHeadersReceived and adds a header, and answers its request for
// authentication with the right credentials, keeping the challenge and the headers that onAuthRequired names. Other
// tests use the same host at the same time, so only the requests whose name starts with "replaced" are changed.
const seen = [];
const nameOf = url => new URL(url).pathname.split("/").pop();
const isOfThisTest = details => nameOf(details.url).startsWith("replaced");
browser.webRequest.onHeadersReceived.addListener(
    details => {
        if (details.statusCode !== 401 || !isOfThisTest(details)) return {};
        const responseHeaders = details.responseHeaders.filter(
            header => header.name.toLowerCase() !== "www-authenticate"
        );
        responseHeaders.push({ name: "WWW-Authenticate", value: 'Basic realm="replaced"' });
        responseHeaders.push({ name: "X-Edited", value: "yes" });
        return { responseHeaders };
    },
    { urls: ["*://*.authrequired.localhost/*"] },
    ["blocking", "responseHeaders"]
);
browser.webRequest.onAuthRequired.addListener(
    details => {
        if (!isOfThisTest(details)) return undefined;
        const headers = details.responseHeaders
            .filter(header => ["www-authenticate", "x-edited"].includes(header.name.toLowerCase()))
            .map(header => `${header.name}: ${header.value}`);
        seen.push({
            name: nameOf(details.url),
            challenge: `${details.scheme} ${details.realm}, responseHeaders ${headers.join(", ")}`,
        });
        return { authCredentials: { username: "user", password: "secret" } };
    },
    { urls: ["*://*.authrequired.localhost/*"] },
    ["blocking", "responseHeaders"]
);

browser.runtime.onMessage.addListener(token => {
    const lines = seen
        .filter(({ name }) => name.endsWith(token))
        .map(({ name, challenge }) => `${name.slice(0, -token.length - 1)}: onAuthRequired ${challenge}`);
    return Promise.resolve(lines);
});
