// Tells the window that opened or holds the page that it loaded, with its query. With "nest", it also loads itself in a
// frame without the secret, as the extension's own page.
const query = location.search;
(top.opener ?? top).postMessage(`loaded ${query}`, "*");
if (new URLSearchParams(query).has("nest")) {
    const frame = document.createElement("iframe");
    frame.src = "page.html?nested";
    document.documentElement.appendChild(frame);
}
