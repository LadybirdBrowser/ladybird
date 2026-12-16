async function withModel(name, run) {
    const server = httpTestServer();
    const { id, uuid } = JSON.parse(await internals.loadTestExtension(name));
    const serve = (path, type, body) =>
        server.createEcho("GET", path, {
            status: 200,
            headers: { "Content-Type": type, "Cache-Control": "no-store" },
            body,
        });
    try {
        await run(uuid, serve);
    } finally {
        await internals.unloadExtension(id);
    }
}

function sendToBackground(tab, type) {
    return new Promise(resolve => {
        const doc = tab.document;
        doc.addEventListener("tabs-reply", () => resolve(JSON.parse(doc.documentElement.dataset.tabsReply)), {
            once: true,
        });
        doc.dispatchEvent(new tab.CustomEvent("tabs-request", { detail: type }));
    });
}
