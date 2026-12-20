async function installNavigationRule(header, allowPrivate = false) {
    const { id, uuid } = JSON.parse(await internals.loadTestExtension("dnr-navigation"));
    if (allowPrivate) {
        const error = await internals.setExtensionPrivateBrowsingAllowed(id, true);
        if (error) throw new Error(error);
    }
    const frame = document.createElement("iframe");
    const loaded = new Promise(resolve => (frame.onload = resolve));
    frame.src = `moz-extension://${uuid}/rules.html`;
    document.body.appendChild(frame);
    await loaded;

    const call = async data => {
        const reply = new Promise(resolve => addEventListener("message", event => resolve(event.data), { once: true }));
        frame.contentWindow.postMessage(data, "*");
        const result = await reply;
        if (result !== "ok") throw new Error(result);
    };
    const scope = new URL(httpTestServer().echoURL("/"));
    await call({ header, urlFilter: `||dnr.localhost:${scope.port}${scope.pathname}` });
    return {
        navigate: (tabId, url) => call({ tabId, url }),
        async unload() {
            frame.remove();
            await internals.unloadExtension(id);
        },
    };
}

async function navigationHeaders(url) {
    const response = await fetch(httpTestServer().recordedRequestHeadersURL(url), { cache: "no-store" });
    return new Headers(await response.json());
}
