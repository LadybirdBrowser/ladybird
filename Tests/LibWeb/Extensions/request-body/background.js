// Keeps what onBeforeRequest tells of the body of each request of the test, by the last part of its path, for a
// listener that asks for the body and for one that does not.
const seen = new Map();
const nameOf = url => new URL(url).pathname.split("/").pop();
const record = (name, line) => {
    if (!seen.has(name)) seen.set(name, []);
    seen.get(name).push(line);
};

function describe(requestBody) {
    if (requestBody === undefined) return "none";
    if (requestBody.formData) return `formData ${JSON.stringify(requestBody.formData)}`;
    if (requestBody.error) return `error ${requestBody.error}`;
    return requestBody.raw
        .map(chunk => {
            const bytes = new Uint8Array(chunk.bytes);
            let text = `raw ${chunk.bytes.constructor.name} ${bytes.length}`;
            if (bytes.length <= 32) text += ` [${Array.from(bytes)}] ${new TextDecoder().decode(bytes)}`;
            if (chunk.truncated) text += ` truncated from ${chunk.originalSize}`;
            return text;
        })
        .join(", ");
}

// Editing a form field or a byte in this listener must not affect the listener that describes the body.
browser.webRequest.onBeforeRequest.addListener(
    ({ requestBody }) => {
        if (requestBody?.formData) requestBody.formData.edited = ["yes"];
        if (requestBody?.raw) new Uint8Array(requestBody.raw[0].bytes)[0] = 0;
    },
    { urls: ["*://*.requestbody.localhost/*"] },
    ["requestBody"]
);
browser.webRequest.onBeforeRequest.addListener(
    details => record(nameOf(details.url), `${details.method} ${details.type}: ${describe(details.requestBody)}`),
    { urls: ["*://*.requestbody.localhost/*"] },
    ["requestBody"]
);
browser.webRequest.onBeforeRequest.addListener(
    details => record(nameOf(details.url), `without the option: ${describe(details.requestBody)}`),
    { urls: ["*://*.requestbody.localhost/*"] }
);

// NB: The extension has no webRequestBlocking permission, so a blocking listener throws.
const blockingListeners = [];
for (const eventName of ["onBeforeRequest", "onAuthRequired"]) {
    try {
        browser.webRequest[eventName].addListener(() => {}, { urls: ["*://*.requestbody.localhost/*"] }, ["blocking"]);
        blockingListeners.push(`blocking ${eventName}: added`);
    } catch (error) {
        blockingListeners.push(`blocking ${eventName}: ${error.constructor.name}: ${error.message}`);
    }
}

browser.runtime.onMessage.addListener(token => {
    const lines = [...blockingListeners];
    for (const [name, events] of seen) {
        if (name.endsWith(token)) lines.push(`${name.slice(0, -token.length - 1)}: ${events.join("; ")}`);
    }
    return Promise.resolve(lines);
});
