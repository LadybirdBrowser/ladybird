// Filters the responses of the requests of the test that name this extension in their "f" parameter, as their "mode"
// parameter asks, and keeps what each filter saw by the "name" parameter, which war/report.html asks for once the
// filter ended.
const reports = new Map();
const waiters = new Map();
const encoder = new TextEncoder();
const decoder = new TextDecoder();

function note(name, line) {
    if (!reports.has(name)) reports.set(name, []);
    reports.get(name).push(line);
}

function finish(name) {
    note(name, "end");
    waiters.get(name)?.(reports.get(name));
}

function joined(chunks) {
    const bytes = new Uint8Array(chunks.reduce((length, chunk) => length + chunk.byteLength, 0));
    let offset = 0;
    for (const chunk of chunks) {
        bytes.set(new Uint8Array(chunk), offset);
        offset += chunk.byteLength;
    }
    return bytes;
}

// Replaces ORIGINAL with FILTERED in the whole body: the filter keeps what it gets, and writes it all at the end.
function replace(filter, name) {
    const chunks = [];
    filter.ondata = event => chunks.push(event.data);
    filter.onstop = () => {
        note(name, `stop: ${filter.status}`);
        filter.write(encoder.encode(decoder.decode(joined(chunks)).replaceAll("ORIGINAL", "FILTERED")));
        filter.close();
        note(name, `closed: ${filter.status}`);
        finish(name);
    };
}

const modes = {
    replace,
    // NB: The listeners of addEventListener() run as the on* handlers do, and a removed one does not.
    pass(filter, name) {
        const removed = () => note(name, "removed listener ran");
        filter.addEventListener("data", removed);
        filter.addEventListener("data", event => filter.write(event.data));
        filter.removeEventListener("data", removed);
        filter.addEventListener("stop", {
            handleEvent(event) {
                note(name, `${event.type} listener`);
                filter.close();
                finish(name);
            },
        });
    },
    // NB: The write takes a Uint8Array or an ArrayBuffer, and nothing else.
    // NB: The body may come in any number of data events, so the probes run in the first one only.
    types(filter, name) {
        let probed = false;
        filter.ondata = event => {
            filter.write(new Uint8Array(event.data));
            if (probed) return;
            probed = true;
            for (const value of ["text", new DataView(new ArrayBuffer(1)), new Uint16Array(1)]) {
                try {
                    filter.write(value);
                } catch (error) {
                    note(name, `write of ${value.constructor.name}: ${error.name}`);
                }
            }
        };
        filter.onstop = () => {
            filter.write(encoder.encode(" and more").buffer);
            filter.close();
            finish(name);
        };
    },
    early(filter, name) {
        filter.ondata = () => {
            filter.write(encoder.encode("early"));
            filter.close();
            try {
                filter.write(encoder.encode("late"));
            } catch (error) {
                note(name, `write after close: ${error.name}`);
            }
            finish(name);
        };
    },
    // NB: The server holds the rest of the body until the filter disconnected.
    disconnect(filter, name, url) {
        filter.ondata = event => {
            filter.write(encoder.encode("[filtered]"));
            filter.write(event.data);
            filter.disconnect();
            note(name, `disconnected: ${filter.status}`);
            fetch(new URL(`/unblock/${url.searchParams.get("chunk_unblock_tokens")}`, url), { mode: "no-cors" });
            finish(name);
        };
    },
    suspend(filter, name) {
        let isSuspended = false;
        let wasSuspended = false;
        filter.ondata = event => {
            if (isSuspended) note(name, "data while suspended");
            filter.write(event.data);
            if (filter.status !== "transferringdata" || wasSuspended) return;
            wasSuspended = true;
            filter.suspend();
            isSuspended = true;
            note(name, `suspended: ${filter.status}`);
            Promise.resolve().then(() => {
                isSuspended = false;
                filter.resume();
                note(name, `resumed: ${filter.status}`);
            });
        };
        filter.onstop = () => {
            filter.close();
            finish(name);
        };
    },
    // NB: What the filter did not take when it disconnects, wherever it was on its way, goes on after what it wrote.
    writefirst(filter, name) {
        filter.ondata = event => {
            filter.write(event.data);
            filter.disconnect();
            note(name, `disconnected: ${filter.status}`);
            finish(name);
        };
    },
    writefirstsuspended(filter, name) {
        filter.ondata = event => {
            filter.write(event.data);
            filter.suspend();
            Promise.resolve().then(() => {
                filter.disconnect();
                note(name, `disconnected: ${filter.status}`);
                finish(name);
            });
        };
    },
    // NB: The filter appends to the body, so a cache that kept what a filter wrote would give it twice.
    append(filter, name, url) {
        filter.ondata = event => filter.write(event.data);
        filter.onstop = () => {
            if (url.searchParams.has("pad")) filter.write(encoder.encode("<!--" + " ".repeat(2 * 1024 * 1024) + "-->"));
            filter.write(encoder.encode("+"));
            filter.close();
            finish(name);
        };
    },
    first(filter, name) {
        filter.ondata = event => filter.write(event.data);
        filter.onstop = () => {
            filter.write(encoder.encode(" A"));
            filter.close();
            finish(name);
        };
    },
};

function attach(details, event) {
    const url = new URL(details.url);
    if (!url.searchParams.getAll("f").includes(browser.runtime.id)) return;
    const mode = url.searchParams.get("mode");
    const name = url.searchParams.get("name");
    // NB: To be first, this extension attaches before the other one can.
    if ((event === "onBeforeRequest") !== (mode === "first")) return;
    if (mode === "late") return;
    const filter = browser.webRequest.filterResponseData(details.requestId);
    note(name, `${mode} ${details.type}${details.fromCache ? " from the cache" : ""}: ${filter.status}`);
    filter.onstart = () => note(name, `start: ${filter.status}`);
    filter.onerror = () => {
        note(name, `error: ${filter.status} ${filter.error}`);
        finish(name);
    };
    modes[mode](filter, name, url);
}

const filter = { urls: ["*://*.responsefilter.localhost/*"] };
browser.webRequest.onBeforeRequest.addListener(details => attach(details, "onBeforeRequest"), filter, ["blocking"]);
browser.webRequest.onHeadersReceived.addListener(details => attach(details, "onHeadersReceived"), filter, ["blocking"]);

// NB: A filter attaches only while a blocking listener handles the request.
browser.webRequest.onCompleted.addListener(details => {
    const url = new URL(details.url);
    if (!url.searchParams.getAll("f").includes(browser.runtime.id) || url.searchParams.get("mode") !== "late") return;
    const name = url.searchParams.get("name");
    const late = browser.webRequest.filterResponseData(details.requestId);
    late.onerror = () => {
        note(name, `late: ${late.status} ${late.error}`);
        finish(name);
    };
}, filter);

browser.runtime.onMessage.addListener(name => {
    if (name === "unknown") {
        for (const requestId of ["123456789012", "abc", ""]) {
            const unknown = browser.webRequest.filterResponseData(requestId);
            unknown.onerror = () => note(name, `"${requestId}": ${unknown.status} ${unknown.error}`);
        }
        const probe = browser.webRequest.filterResponseData("0");
        probe.onerror = () => finish(name);
    }
    const lines = reports.get(name);
    if (lines?.includes("end")) return Promise.resolve(lines);
    return new Promise(resolve => waiters.set(name, resolve));
});
