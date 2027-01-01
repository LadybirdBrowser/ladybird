(async () => {
    if (!location.search.includes(new URL(browser.runtime.getURL("/")).host)) return;
    if (document.readyState !== "complete") await new Promise(resolve => (window.onload = resolve));
    const page = window.wrappedJSObject;
    const url = browser.runtime.getURL("data.json");
    const lines = [];
    const say = async (name, start, makeRequest = () => new XMLHttpRequest()) => {
        try {
            const request = makeRequest();
            const ended = new Promise(resolve => (request.onloadend = resolve));
            start(request);
            await ended;
            lines.push(`${name}: ${request.status} ${request.responseText}`.trim());
        } catch (error) {
            lines.push(`${name}: threw ${error.name}`);
        }
    };
    const openAndSend = request => {
        request.open("GET", url);
        request.send();
    };

    await say("content script's request", openAndSend);
    await say("sent by the page", request => {
        request.open("GET", url);
        page.sendRequest(request);
    });
    await say("opened by the page", request => {
        page.openRequest(request, url);
        request.send();
    });
    await say("opened by the page, then by the content script", request => {
        page.openRequest(request, url);
        openAndSend(request);
    });
    await say("created by the page", openAndSend, () => XPCNativeWrapper(page.createRequest()));
    await say("synchronous", request => {
        request.open("GET", url, false);
        request.send();
    });
    await say("synchronous, sent by the page", request => {
        request.open("GET", url, false);
        page.sendRequest(request);
    });
    const frame = document.querySelector("iframe");
    await say("created in a frame", openAndSend, () => new frame.contentWindow.XMLHttpRequest());

    document.documentElement.dataset.lines = lines.join("\n");
    document.dispatchEvent(new Event("finish"));
})();
