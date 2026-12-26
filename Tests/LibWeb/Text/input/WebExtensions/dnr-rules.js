async function loadRulesExtension() {
    const { id, uuid } = JSON.parse(await internals.loadTestExtension("dnr-hosts"));
    const frame = document.createElement("iframe");
    const loaded = new Promise(resolve => (frame.onload = resolve));
    frame.src = `moz-extension://${uuid}/rules.html`;
    document.body.appendChild(frame);
    await loaded;
    const call = async data => {
        const reply = new Promise(resolve => addEventListener("message", event => resolve(event.data), { once: true }));
        frame.contentWindow.postMessage(data, "*");
        const result = await reply;
        if (typeof result === "string" && result !== "ok") throw new Error(result);
        return result;
    };
    return {
        id,
        uuid,
        update: (method, addRules) => call({ method, addRules }),
        isRegexSupported: (options, callback = false) => call({ method: "isRegexSupported", options, callback }),
        async unload() {
            frame.remove();
            await internals.unloadExtension(id);
        },
    };
}
