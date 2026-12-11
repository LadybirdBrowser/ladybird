// Fills the messages that a page may keep waiting from a frame, and reports what a message gets while the frame is
// there and once it is gone.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    const describe = async promise => {
        try {
            return JSON.stringify(await promise);
        } catch (error) {
            return `error: ${error.message}`;
        }
    };
    // NB: The pages of the extension that run tests at the same time get the messages of this one, so each names its
    //     own with an ID.
    const page = crypto.randomUUID();
    const send = message => browser.runtime.sendMessage({ ...message, page });
    const fromFrame = data =>
        new Promise(resolve =>
            addEventListener("message", event => {
                if (event.data === data) resolve();
            })
        );
    const addFrame = (source, data) => {
        const ready = fromFrame(data);
        const frame = document.createElement("iframe");
        frame.src = `${source}#${page}`;
        document.documentElement.appendChild(frame);
        return ready.then(() => frame);
    };

    // NB: A page has at most 1024 messages that wait for an answer, those of all its documents together. The sender
    //     keeps that many waiting with the receiver.
    const receiver = await addFrame("messaging-receiver.html", "receiver ready");
    const sender = await addFrame("messaging-sender.html", "sender done");
    report(`one message too many: ${await describe(send({ kind: "receiver" }))}`);

    // NB: The messages of a document that went away do not count against the page any more. Its process tells the
    //     browser that the document went away in the task that unloads it, so a message of a later task comes after.
    const senderGone = new Promise(resolve =>
        sender.contentWindow.addEventListener("unload", () => setTimeout(resolve, 0))
    );
    sender.remove();
    await senderGone;
    report(`after a sender with held messages is gone: ${await describe(send({ kind: "receiver" }))}`);
    receiver.remove();

    parent.postMessage(lines, "*");
})();
