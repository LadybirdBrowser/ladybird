// Reports to the page that embeds it which URLs this extension page may give itself with the History API.
const results = [];
function attempt(method, url) {
    try {
        history[method](null, "", url);
        results.push(`${method} ${url}: ${location.pathname}${location.search}${location.hash}`);
    } catch (error) {
        results.push(`${method} ${url}: ${error.name}`);
    }
}
attempt("pushState", "other.html?query=1");
attempt("replaceState", "/war/elsewhere/page.html?second#fragment");
attempt("pushState", "moz-extension://c0ffee00-0000-4000-8000-000000000002/war/page.html");
attempt("replaceState", "https://example.com/");
parent.postMessage({ type: "history state", results }, "*");
