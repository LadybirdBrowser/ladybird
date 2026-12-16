// A page that the ports page embeds, with an ID in its fragment. It takes the ports named "receiver:" and its ID, and
// tells the page that embeds it once it has one. With "open" in its fragment, it opens a port named "opener:" and its
// ID instead. With "close" in its fragment, it opens a port named "closer:" and its ID, posts on it and closes it
// before the port has its ID.
const [kind, id] = location.hash.substring(1).split(":");
if (kind === "first" || kind === "second") {
    browser.runtime.onConnect.addListener(port => {
        if (port.name !== `both:${id}`) {
            port.disconnect();
            return;
        }
        const received = [];
        port.onMessage.addListener(value => received.push(value));
        port.onDisconnect.addListener(() => {
            const message = `${kind}: ${received.join(",")}, ${port.error}, ${browser.runtime.lastError}`;
            parent.postMessage({ id, message }, "*");
        });
    });
    parent.postMessage({ id, message: kind }, "*");
} else if (kind === "close") {
    const port = browser.runtime.connect({ name: `closer:${id}` });
    port.postMessage("posted before the close");
    port.disconnect();
} else if (kind === "open") {
    const port = browser.runtime.connect({ name: `opener:${id}` });
    port.onMessage.addListener(message => parent.postMessage({ id, message }, "*"));
} else {
    browser.runtime.onConnect.addListener(port => {
        if (port.name !== `receiver:${id}`) {
            port.disconnect();
            return;
        }
        port.postMessage("hello from the receiver");
    });
    parent.postMessage({ id, message: "listening" }, "*");
}
