// Answers the request for authentication of each request of the test as the last part of its path says, before the
// token of the copy of the test, and keeps what each event told.
const seen = new Map();
const nameOf = url => new URL(url).pathname.split("/").pop();
const record = (name, line) => {
    if (!seen.has(name)) seen.set(name, []);
    seen.get(name).push(line);
};
// NB: The report waits for the last event of each request, which travels apart from the report.
const ended = new Map();
const endOf = name => {
    if (!ended.has(name)) {
        let resolve;
        ended.set(name, { promise: new Promise(r => (resolve = r)), resolve });
    }
    return ended.get(name);
};
const right = { authCredentials: { username: "user", password: "secret" } };

browser.webRequest.onAuthRequired.addListener(
    details => {
        const name = nameOf(details.url);
        record(
            name,
            `${details.statusCode} ${details.scheme} ${details.realm} isProxy=${details.isProxy} ` +
                `challenger=${details.challenger.host}`
        );
        const kind = name.split("-")[0];
        if (["right", "post", "digest", "proxy", "own", "chain", "chaintarget", "omitted", "frame"].includes(kind))
            return right;
        if (kind.startsWith("cross")) return right;
        if (kind === "wrong") return { authCredentials: { username: "user", password: "wrong" } };
        if (kind === "cancel") return { cancel: true };
        if (kind === "async") return Promise.resolve().then(() => right);
        return undefined;
    },
    { urls: ["*://*.authrequired.localhost/*"] },
    ["blocking", "responseHeaders"]
);

for (const eventName of [
    "onBeforeSendHeaders",
    "onSendHeaders",
    "onHeadersReceived",
    "onResponseStarted",
    "onBeforeRedirect",
    "onCompleted",
    "onErrorOccurred",
]) {
    browser.webRequest[eventName].addListener(
        details => {
            record(nameOf(details.url), `${eventName} ${details.statusCode ?? ""}`.trim());
            if (eventName === "onBeforeRedirect" || eventName === "onCompleted" || eventName === "onErrorOccurred")
                endOf(nameOf(details.url)).resolve();
        },
        { urls: ["*://*.authrequired.localhost/*"] }
    );
}

browser.runtime.onMessage.addListener(async token => {
    for (const name of seen.keys()) if (name.endsWith(token)) await endOf(name).promise;
    const lines = [];
    for (const [name, events] of seen) {
        if (name.endsWith(token)) lines.push(`${name.slice(0, -token.length - 1)}: ${events.join("; ")}`);
    }
    return lines;
});
