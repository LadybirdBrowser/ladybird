// Attaches a filter to the requests of the test that name this extension, which appends " B" to the body, and keeps
// how it ended by the "name" parameter, which war/report.html asks for. With a "signal" parameter, the filter never
// writes, and lets the test know through the server once it got the body, by unblocking the token of that parameter.
const reports = new Map();
const waiters = new Map();

function finish(name, line) {
    reports.set(name, [line]);
    waiters.get(name)?.([line]);
}

browser.runtime.onMessage.addListener(name =>
    reports.has(name) ? Promise.resolve(reports.get(name)) : new Promise(resolve => waiters.set(name, resolve))
);

browser.webRequest.onHeadersReceived.addListener(
    details => {
        const url = new URL(details.url);
        if (!url.searchParams.getAll("f").includes(browser.runtime.id)) return;
        const filter = browser.webRequest.filterResponseData(details.requestId);
        const name = url.searchParams.get("name");
        filter.onerror = () => finish(name, `error: ${filter.status} ${filter.error}`);
        const signal = url.searchParams.get("signal");
        if (signal !== null) {
            let signaled = false;
            filter.ondata = () => {
                if (signaled) return;
                signaled = true;
                fetch(new URL(`/unblock/${signal}`, url), { mode: "no-cors" });
            };
            return;
        }
        filter.ondata = event => filter.write(event.data);
        filter.onstop = () => {
            filter.write(new TextEncoder().encode(" B"));
            filter.close();
            finish(name, `closed: ${filter.status}`);
        };
    },
    { urls: ["*://*.responsefilter.localhost/*"] },
    ["blocking"]
);
