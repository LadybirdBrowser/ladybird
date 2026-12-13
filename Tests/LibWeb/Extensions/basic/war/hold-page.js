// Holds the request for the URL that the fragment names, without end, and tells the window that opened the page once it
// holds it. Goes to another page once that window says so.
const url = decodeURIComponent(location.hash.substring(1));
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url !== url) return;
        opener.postMessage("held", "*");
        return new Promise(() => {});
    },
    { urls: ["*://*.webrequest.localhost/*"] },
    ["blocking"]
);
addEventListener("message", event => {
    if (event.data === "leave") location.href = "enums-page.html";
});
// NB: The listener is added once the Hub answers a call that the page makes after it.
browser.runtime.sendMessage({ kind: "ping" }).then(() => opener.postMessage("ready", "*"));
