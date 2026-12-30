// Keep the extension that clears data separate from the one observing what remains.
async function loadBrowsingDataExtension(nextMessage, { allowPrivate = false } = {}) {
    const { id, uuid } = JSON.parse(await internals.loadTestExtension("browsing-data"));
    if (allowPrivate) await internals.setExtensionPrivateBrowsingAllowed(id, true);
    const frame = document.createElement("iframe");
    frame.src = `moz-extension://${uuid}/page.html`;
    document.body.appendChild(frame);
    await nextMessage(message => message.ready);
    const remove = async (call, ...args) => {
        frame.contentWindow.postMessage({ call, args }, "*");
        const { result } = await nextMessage(message => message.result === "resolved" || message.result === "rejected");
        return result;
    };
    return { id, remove };
}
