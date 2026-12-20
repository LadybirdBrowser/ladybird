async function loadRulesExtension() {
    const { id, uuid } = JSON.parse(await internals.loadTestExtension("dnr-hosts"));
    const frame = document.createElement("iframe");
    const loaded = new Promise(resolve => (frame.onload = resolve));
    frame.src = `moz-extension://${uuid}/rules.html`;
    document.body.appendChild(frame);
    await loaded;
    const update = async (method, addRules) => {
        const reply = new Promise(resolve => addEventListener("message", event => resolve(event.data), { once: true }));
        frame.contentWindow.postMessage({ method, addRules }, "*");
        const result = await reply;
        if (result !== "ok") throw new Error(result);
    };
    return {
        uuid,
        update,
        async unload() {
            frame.remove();
            await internals.unloadExtension(id);
        },
    };
}
