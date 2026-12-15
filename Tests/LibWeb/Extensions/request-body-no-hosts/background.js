// Asks for the body of the requests of the test, but has no access to the page that makes them.
const seen = [];
browser.webRequest.onBeforeRequest.addListener(
    details => {
        const name = new URL(details.url).pathname.split("/").pop();
        seen.push({ name, line: `${details.method} ${details.type}: ${details.requestBody ? "requestBody" : "none"}` });
    },
    { urls: ["*://target.requestbody.localhost/*"] },
    ["requestBody"]
);

browser.runtime.onMessage.addListener(token => {
    const lines = seen
        .filter(({ name }) => name.endsWith(token))
        .map(({ name, line }) => `no access, ${name.slice(0, -token.length - 1)}: ${line}`);
    return Promise.resolve(lines.length ? lines : ["no access: no events"]);
});
