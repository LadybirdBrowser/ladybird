// The test opens this page, and sends it what to request. The page answers once that is done, except for a document,
// which tells the test itself what its referrer is.
const loaded = element =>
    new Promise(resolve => {
        element.onload = element.onerror = resolve;
        document.head.append(element);
    });
const requests = {
    background: request => browser.runtime.sendMessage(request),
    page: request => requestInOneWay(request),
    worker: request =>
        new Promise(resolve => {
            const worker = new Worker("worker.js");
            worker.onmessage = resolve;
            worker.postMessage(request);
        }),
    image: ({ url }) => loaded(Object.assign(document.createElement("img"), { src: url })),
    style: ({ url }) => loaded(Object.assign(document.createElement("link"), { rel: "stylesheet", href: url })),
};
const documents = {
    frame: ({ url }) => document.documentElement.append(Object.assign(document.createElement("iframe"), { src: url })),
    window: ({ url }) => open(url),
    link: ({ url }) => {
        const link = Object.assign(document.createElement("a"), { href: url });
        document.documentElement.append(link);
        link.click();
    },
};
const test = opener?.opener ?? top.opener;
if (new URLSearchParams(location.search).has("report")) {
    test.postMessage({ answer: document.referrer }, "*");
} else {
    addEventListener("message", async event => {
        const { from, ...request } = event.data;
        if (documents[from]) return documents[from](request);
        await requests[from](request);
        test.postMessage({ answer: "done" }, "*");
    });
    test.postMessage({ answer: "ready" }, "*");
}
