// Sends messages to the background page with runtime.sendMessage(), and reports the answers.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    // NB: The page that sends a message does not get it. The other pages of the extension that run tests at the same
    //     time do, so the page answers only its own messages. It leaves those to hold to the receiver below.
    const page = crypto.randomUUID();
    browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
        if (message?.page === page && message.kind !== "hold") sendResponse("from the sender");
    });
    const send = message => browser.runtime.sendMessage({ ...message, page });

    // NB: The page is in a frame of the tab of the test, whose IDs differ from run to run.
    const echoed = send({ kind: "echo", value: { b: 1, a: [2, null] } }).then(({ message, sender }) => ({
        message,
        sender: {
            ...sender,
            documentId: typeof sender.documentId,
            windowId: typeof sender.windowId,
            tab: typeof sender.tab,
            frameId: typeof sender.frameId,
        },
    }));
    report(`echo: ${await describe(echoed)}`);
    // NB: Blobs and files cross as other browsers clone them, as the message and in the answer.
    const binary = async value =>
        value instanceof File
            ? `File ${value.name} ${value.type} ${value.lastModified} ${await value.text()}`
            : value instanceof Blob
              ? `Blob ${value.type} ${await value.text()}`
              : JSON.stringify(value);
    const { message: echoedBinary } = await send({
        kind: "echo",
        value: {
            blob: new Blob(["blob bytes"], { type: "text/plain" }),
            file: new File(["file"], "a.txt", { lastModified: 5 }),
        },
    });
    report(`blob: ${await binary(echoedBinary.blob)}, file: ${await binary(echoedBinary.file)}`);
    // NB: A page that took the iterator of arrays away still gets blobs.
    const iterator = Object.getOwnPropertyDescriptor(Array.prototype, Symbol.iterator);
    const iteratorless = new Blob(["no iterator"], { type: "text/plain" });
    let echoedIteratorless;
    try {
        delete Array.prototype[Symbol.iterator];
        echoedIteratorless = (await send({ kind: "echo", value: iteratorless })).message;
    } finally {
        Object.defineProperty(Array.prototype, Symbol.iterator, iterator);
    }
    report(`blob without the iterator of arrays: ${await binary(echoedIteratorless)}`);
    report(`promise: ${await describe(send({ kind: "promise" }))}`);
    report(`later: ${await describe(send({ kind: "later" }))}`);
    report(`reject: ${await describe(send({ kind: "reject" }))}`);
    report(`second listener: ${await describe(send({ kind: "second" }))}`);
    report(`late callback: ${await describe(send({ kind: "late callback" }))}`);
    report(`no answer: ${await describe(send({ kind: "none" }))}`);
    report(`own ID: ${await describe(browser.runtime.sendMessage(browser.runtime.id, { kind: "promise" }))}`);
    report(`other ID: ${await describe(browser.runtime.sendMessage("other@example.org", { kind: "promise" }))}`);
    try {
        browser.runtime.sendMessage(() => {});
    } catch (error) {
        report(`callback without a message: ${error.name}`);
    }
    await new Promise(resolve => {
        browser.runtime.sendMessage({ kind: "promise" }, response => {
            report(`browser callback: ${response}`);
            resolve();
        });
    });
    try {
        browser.runtime.sendMessage();
    } catch (error) {
        report(`no arguments: ${error.name}`);
    }
    await new Promise(resolve =>
        chrome.runtime.sendMessage({ kind: "promise" }, response => {
            report(`chrome callback: ${response}, lastError: ${chrome.runtime.lastError}`);
            resolve();
        })
    );
    report(`hasListeners: ${browser.runtime.onMessage.hasListeners()}`);
    report(`message and empty options: ${await describe(browser.runtime.sendMessage("plain", {}))}`);
    report(`message and null options: ${await describe(browser.runtime.sendMessage("plain", null))}`);
    report(`empty ID: ${await describe(browser.runtime.sendMessage("", { kind: "promise" }, {}))}`);
    const options = { includeTlsChannelId: true };
    report(`boolean option: ${await describe(browser.runtime.sendMessage("plain", options))}`);
    report(`explicit ID and options: ${await describe(browser.runtime.sendMessage(browser.runtime.id, "plain", {}))}`);
    const sendWithOptions = async (...args) => chrome.runtime.sendMessage(...args);
    for (const includeTlsChannelId of [undefined, null]) {
        const message = { kind: "promise", page };
        const options = { includeTlsChannelId };
        report(`${includeTlsChannelId} option: ${await describe(sendWithOptions(message, options))}`);
        const reply = sendWithOptions(chrome.runtime.id, message, options);
        report(`explicit ID and ${includeTlsChannelId} option: ${await describe(reply)}`);
    }
    for (const [label, args] of [
        ["invalid ID", [{}, { kind: "promise" }]],
        ["unknown option", [null, "plain", { unknown: true }]],
        ["invalid option without ID", [{ kind: "promise" }, { includeTlsChannelId: "true" }]],
        ["invalid option", [null, "plain", { includeTlsChannelId: 1 }]],
    ]) {
        try {
            const result = browser.runtime.sendMessage(...args);
            report(`${label}: asynchronous`);
            await describe(result);
        } catch (error) {
            report(`${label}: ${error.name}`);
        }
    }
    report(`response too long: ${await describe(send({ kind: "too long" }))}`);
    report(`read then: ${await describe(send({ kind: "read then" }))}`);
    report(`throwing then: ${await describe(send({ kind: "throwing then" }))}`);
    report(`throwing message: ${await describe(send({ kind: "throwing message" }))}`);

    const receiverReady = new Promise(resolve =>
        addEventListener("message", event => {
            if (event.data === "receiver ready") resolve();
        })
    );
    const receiver = document.createElement("iframe");
    receiver.src = `messaging-receiver.html#${page}`;
    document.body.appendChild(receiver);
    await receiverReady;
    report(`receiver: ${await describe(send({ kind: "receiver" }))}`);
    report(`function answer with another receiver: ${await describe(send({ kind: "function" }))}`);

    // NB: The receiver answers the message after the ones it holds, so it has them all before it goes away.
    const held = [];
    for (let i = 0; i < 3; ++i) held.push(describe(send({ kind: "hold" })));
    report(`after held messages: ${await describe(send({ kind: "receiver" }))}`);
    receiver.remove();
    const answers = new Set(await Promise.all(held));
    report(`held messages once the receiver is gone: ${[...answers].map(String).join(", ")}`);

    parent.postMessage(lines, "*");
})();
