// Tells the window that opened the page what fromCache the events of the requests for the URL that the fragment names
// say.
const url = decodeURIComponent(location.hash.substring(1));
for (const name of ["onHeadersReceived", "onResponseStarted", "onCompleted"]) {
    browser.webRequest[name].addListener(
        details => {
            if (details.url !== url) return;
            const ip = ["127.0.0.1", "::1"].includes(details.ip) ? "loopback" : details.ip;
            opener.postMessage(
                `${name}: ${details.statusCode} ${details.statusLine}, ${ip ?? "no IP"}, cached ${details.fromCache}`,
                "*"
            );
        },
        { urls: ["http://*.shared.localhost/*"] }
    );
}
// NB: The listeners are added once the Hub answers a call that the page makes after them.
browser.runtime.sendMessage({ kind: "ping" }).then(() => opener.postMessage("ready", "*"));
