async function loadPanel(name, nextMessage) {
    const { id, uuid } = JSON.parse(await internals.loadTestExtension("contextual-panel"));
    const frame = document.createElement("iframe");
    frame.src = `moz-extension://${uuid}/war/page.html#${name}`;
    document.body.appendChild(frame);
    const take = async key => {
        const message = await nextMessage(message => message.name === `#${name}` && (key in message || message.error));
        if (message.error) throw new Error(message.error);
        return message[key];
    };
    await take("ready");
    const state = async (command = {}) => {
        frame.contentWindow.postMessage(command, "*");
        return take("state");
    };
    const click = async () => {
        const error = await internals.clickExtensionAction(id);
        if (error) throw new Error(error);
        println(`${name} loaded ${await take("loaded")}`);
    };
    return { id, state, click, loaded: () => take("loaded"), unload: () => internals.unloadExtension(id) };
}
