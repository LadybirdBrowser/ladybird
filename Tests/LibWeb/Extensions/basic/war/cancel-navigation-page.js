// Cancels the navigations to the URLs that the fragment names, in onBeforeRequest or onHeadersReceived as it says (or
// not at all), and tells the opener which events each one saw once it ended.
const cancels = JSON.parse(decodeURIComponent(location.hash.substring(1)));
const filter = { urls: ["*://*.webrequest.localhost/*", browser.runtime.getURL("war/*")] };
const seen = new Map(Object.keys(cancels).map(url => [url, []]));
const note = (url, entry) => seen.get(url)?.push(entry);
const cancelIn = phase => details => {
    if (cancels[details.url] === phase) return { cancel: true };
};
browser.webRequest.onBeforeRequest.addListener(cancelIn("onBeforeRequest"), filter, ["blocking"]);
browser.webRequest.onHeadersReceived.addListener(cancelIn("onHeadersReceived"), filter, ["blocking"]);
browser.webRequest.onErrorOccurred.addListener(details => {
    const ip = ["127.0.0.1", "::1"].includes(details.ip) ? "loopback" : details.ip;
    note(details.url, `webRequest ${details.error} (${"ip" in details ? ip : "no IP"})`);
    if ("statusCode" in details || "statusLine" in details) note(details.url, "unexpected HTTP status");
}, filter);
browser.webNavigation.onCommitted.addListener(details => note(details.url, "committed"));
browser.webNavigation.onErrorOccurred.addListener(details => {
    if (!seen.has(details.url)) return;
    note(details.url, `webNavigation ${details.error}`);
    opener.postMessage({ url: details.url, events: seen.get(details.url) }, "*");
});
// NB: The listeners are added once the Hub answers a call that the page makes after them.
browser.runtime.sendMessage({ kind: "ping" }).then(() => opener.postMessage("ready", "*"));
