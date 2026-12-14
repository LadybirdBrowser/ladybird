// NB: The request that starts before the synchronous one waits for the listener, which runs only after the synchronous
//     request, as that cannot wait for the listener of this page.
const cancelled = fetch("http://sync-request-cancel.localhost/").then(
    () => false,
    () => listenerCancelled
);
const request = new XMLHttpRequest();
request.open("GET", "http://sync-request.localhost/", false);
try {
    request.send();
} catch {}
