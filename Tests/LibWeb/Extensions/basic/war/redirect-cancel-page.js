// Cancels the request for the redirect target that the fragment names, once the request that redirected to it ended, so
// that the end of the first hop of the chain comes while the listener holds the second.
const [redirecting, target] = decodeURIComponent(location.hash.substring(1)).split(" ");
let redirected;
const firstHopEnded = new Promise(resolve => (redirected = resolve));
browser.webRequest.onBeforeRedirect.addListener(
    details => {
        if (details.url === redirecting) redirected();
    },
    { urls: ["*://*.webrequest.localhost/*"] }
);
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (details.url === target) return firstHopEnded.then(() => ({ cancel: true }));
    },
    { urls: ["*://*.webrequest.localhost/*"] },
    ["blocking"]
);
// NB: The listeners are added once the Hub answers a call that the page makes after them.
browser.runtime.sendMessage({ kind: "ping" }).then(() => opener.postMessage("ready", "*"));
