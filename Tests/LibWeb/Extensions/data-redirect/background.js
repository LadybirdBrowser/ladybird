// Answers the requests of the test with data: URLs, by the start of the last part of their path, and keeps what
// webRequest tells of each, and the errors that the API reports.
const events = new Map();
const errors = [];
const nameOf = url => new URL(url).pathname.split("/").pop();

addEventListener("error", event => errors.push(event.error?.message ?? event.message));

for (const event of [
    "onBeforeRequest",
    "onBeforeSendHeaders",
    "onSendHeaders",
    "onHeadersReceived",
    "onResponseStarted",
    "onBeforeRedirect",
    "onCompleted",
    "onErrorOccurred",
]) {
    browser.webRequest[event].addListener(
        details => {
            const name = nameOf(details.url);
            if (!events.has(name)) events.set(name, []);
            let line = `${event} ${details.type}`;
            if (event === "onBeforeRedirect") line += ` to ${details.redirectUrl.slice(0, 22)}`;
            if (event === "onCompleted") line += ` ${details.statusCode}`;
            if (event === "onErrorOccurred") line += ` ${details.error}`;
            events.get(name).push(line);
        },
        { urls: ["*://*.dataredirect.localhost/*"] }
    );
}

const answers = {
    json: 'data:application/json,{"answer":42}',
    head: 'data:application/json,{"answer":44}',
    coep: "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='3' height='2'/>",
    fetch: "data:application/json;base64,eyJhbnN3ZXIiOjQzfQ==",
    image: "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='7' height='5'/>",
    frame: "data:text/html,<p>from the extension",
    navigation: "data:text/html,<p>from the extension",
    long: `data:text/plain,${"x".repeat(600 * 1024)}`,
    // NB: The comma is in the fragment, so the URL has no body.
    nobody: "data:text/plain#x,y",
    undecodable: "data:text/plain;base64,%FF",
};
browser.webRequest.onBeforeRequest.addListener(
    details => {
        const answer = answers[nameOf(details.url).split("-")[0]];
        if (answer) return { redirectUrl: answer };
    },
    { urls: ["*://*.dataredirect.localhost/*"] },
    ["blocking"]
);
// NB: A request for a file of the extension is never answered with a data: URL, and the file loads.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url.includes("/war/own.json")) return { redirectUrl: 'data:application/json,{"own":false}' };
    },
    { urls: [browser.runtime.getURL("*")] },
    ["blocking"]
);

browser.runtime.onMessage.addListener(token => {
    const lines = [];
    for (const kind of [
        "json",
        "head",
        "fetch",
        "image",
        "coep",
        "frame",
        "navigation",
        "long",
        "nobody",
        "undecodable",
        "nohosts",
    ]) {
        lines.push(`${kind}: ${(events.get(`${kind}-${token}`) ?? ["no events"]).join(", ")}`);
    }
    for (const error of errors) {
        if (error.includes(token)) lines.push(`error: ${error.replace(/[a-z-]+:\/\/\S*/, "<url>")}`);
    }
    // NB: This error names no request, so the copies of the test that run at the same time cannot tell theirs apart.
    const withoutBody = "A redirect to a data: URL without a body is not allowed";
    lines.push(`error without a body: ${errors.includes(withoutBody)}`);
    return Promise.resolve(lines);
});
