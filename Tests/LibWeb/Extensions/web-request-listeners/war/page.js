(async () => {
    const event = browser.webRequest.onBeforeRequest;
    const urls = ["<all_urls>"];
    const lines = [];
    const check = (name, filter, options) => {
        const listener = () => {};
        try {
            event.addListener(listener, filter, options);
            lines.push(`${name}: registered ${event.hasListener(listener)}`);
        } catch (error) {
            lines.push(`${name}: ${error.message} registered ${event.hasListener(listener)}`);
        }
        event.removeListener(listener);
    };
    check("missing filter");
    check("missing urls", {});
    check("non-array urls", { urls: "bad" });
    check("non-string url", { urls: [42] });
    check("non-array types", { urls, types: "image" });
    check("bad tab", { urls, tabId: "one" });
    check("bad window", { urls, windowId: 1.5 });
    check("bad incognito", { urls, incognito: 1 });
    check("non-array options", { urls }, "blocking");
    check("non-string option", { urls }, [42]);
    check("empty urls", { urls: [] });
    check("empty types", { urls, types: [] });
    check("unknown type", { urls, types: ["unknown"] });
    check("unknown option", { urls }, ["requestBody", "unknown"]);
    check("wrong event", { urls }, ["requestHeaders"]);
    check("extra headers", { urls }, ["extraHeaders"]);
    check("blocking", { urls }, ["blocking"]);

    const url = decodeURIComponent(location.hash.slice(1));
    const types = ["unknown", "xmlhttprequest"];
    let listener;
    const seen = new Promise(resolve => {
        listener = details => {
            if (details.url === url) resolve(true);
        };
    });
    event.addListener(listener, { urls, types });
    await browser.management.getSelf();
    await (await fetch(url)).text();
    lines.push(`mixed types: ${event.hasListener(listener)}, seen ${await seen}, input ${types.join(",")}`);
    event.removeListener(listener);
    lines.push(`removed: ${event.hasListener(listener)}`);
    parent.postMessage(lines, "*");
})().catch(error => parent.postMessage([String(error)], "*"));
