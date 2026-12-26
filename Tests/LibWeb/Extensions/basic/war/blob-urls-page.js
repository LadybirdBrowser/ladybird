const read = url =>
    fetch(url).then(
        response => response.text(),
        () => "refused"
    );

(async () => {
    const pageUrl = decodeURIComponent(location.hash.slice(1));
    const background = await browser.runtime.getBackgroundPage();
    const backgroundUrl = background.URL.createObjectURL(new background.Blob(["background page's blob"]));
    const ownUrl = URL.createObjectURL(new Blob(["extension page's blob"]));
    const worker = new Worker("worker-blob-url.js");
    const workerUrl = await new Promise(resolve => (worker.onmessage = event => resolve(event.data)));
    parent.postMessage(
        {
            results: {
                "background page": await read(backgroundUrl),
                "extension page": await read(ownUrl),
                "extension worker": await read(workerUrl),
                "web page": await read(pageUrl),
            },
            ownUrl,
        },
        "*"
    );
})();
