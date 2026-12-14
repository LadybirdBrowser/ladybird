// NB: The synchronous request of this page cannot wait for the listener of the background page either, as the pages of
//     the extension share one event loop, which the request pauses.
const request = new XMLHttpRequest();
request.open("GET", "http://sync-request-page.localhost/", false);
try {
    request.send();
} catch {}
parent.postMessage("done", "*");
