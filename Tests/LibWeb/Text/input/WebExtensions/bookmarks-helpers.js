// Exercise the bookmarks API from an extension page. Events may arrive before the call
// returns and include edits from other extensions, so pick them by bookmark ID.
async function loadBookmarksExtension() {
    const { id, uuid } = JSON.parse(await internals.loadTestExtension("bookmarks"));
    const { nextMessage, messages } = messageQueue();
    const iframe = document.createElement("iframe");
    iframe.src = `moz-extension://${uuid}/bookmarks-page.html`;
    document.body.appendChild(iframe);
    const ready = await nextMessage(message => message.ready);
    if (!ready.events) throw new Error("Missing bookmark events");

    let nextId = 0;
    const call = async (method, ...args) => {
        const id = ++nextId;
        iframe.contentWindow.postMessage({ id, call: method, args }, "*");
        const reply = await nextMessage(message => message.id === id);
        if (reply.error !== undefined) throw new Error(reply.error);
        return reply.result;
    };
    const event = async (name, id) => (await nextMessage(message => message.event === name && message.id === id)).info;
    const setBookmarks = async items => {
        const error = await internals.changeHistoryForTesting(
            "bookmarks-set",
            JSON.stringify({ extension: id, items })
        );
        if (error) throw new Error(error);
    };
    return { id, call, event, messages, setBookmarks, ready };
}
