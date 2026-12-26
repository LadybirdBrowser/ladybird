// Load an extension and ask its page to make downloads API calls. Keep the events that arrive
// between calls, as the download may have completed by the time the test learns its ID.
async function loadDownloadsExtension(name = "downloads") {
    const { id, uuid } = JSON.parse(await internals.loadTestExtension(name));
    const { nextMessage } = messageQueue();
    const iframe = document.createElement("iframe");
    iframe.src = `moz-extension://${uuid}/downloads-page.html`;
    document.body.appendChild(iframe);
    await nextMessage(message => message.ready);

    let nextId = 0;
    const call = async (name, args, ...extra) => {
        const id = ++nextId;
        iframe.contentWindow.postMessage({ id, call: name, args, extra }, "*");
        const reply = await nextMessage(message => message.id === id);
        return reply.error !== undefined ? `error: ${reply.error}` : reply.result;
    };
    const ended = id =>
        nextMessage(
            message =>
                message.event === "onChanged" &&
                message.argument.id === id &&
                ["complete", "interrupted"].includes(message.argument.state?.current)
        );

    // Other copies may be running at the same time. Give each its own file names and
    // show only the last component of the path, with either kind of separator.
    const token = `d${uniqueID()}`;
    const relative = filename =>
        filename.slice(Math.max(filename.lastIndexOf("/"), filename.lastIndexOf("\\")) + 1).replace(token, "<token>");
    const search = async query => {
        const result = await call("search", query);
        return Array.isArray(result) ? result.map(item => relative(item.filename)).join(", ") : result;
    };
    return { id, call, ended, nextMessage, token, relative, search };
}
