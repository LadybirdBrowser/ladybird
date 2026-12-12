// Sends messages to the background page with runtime.sendMessage(), and reports the answers.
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
        sender: { ...sender, tab: typeof sender.tab, frameId: typeof sender.frameId },
    }));
    report(`echo: ${await describe(echoed)}`);
    report(`promise: ${await describe(send({ kind: "promise" }))}`);
    report(`later: ${await describe(send({ kind: "later" }))}`);
    report(`reject: ${await describe(send({ kind: "reject" }))}`);
    report(`second listener: ${await describe(send({ kind: "second" }))}`);
    report(`no answer: ${await describe(send({ kind: "none" }))}`);
    report(`function answer: ${await describe(send({ kind: "function" }))}`);
    report(`own ID: ${await describe(browser.runtime.sendMessage(browser.runtime.id, { kind: "promise" }))}`);
    report(`other ID: ${await describe(browser.runtime.sendMessage("other@example.org", { kind: "promise" }))}`);
    report(`function message: ${await describe(browser.runtime.sendMessage(() => {}))}`);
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
    report(`response too long: ${await describe(send({ kind: "too long" }))}`);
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

    // NB: The receiver answers the message after the ones it holds, so it has them all before it goes away.
    const held = [];
    for (let i = 0; i < 3; ++i) held.push(describe(send({ kind: "hold" })));
    report(`after held messages: ${await describe(send({ kind: "receiver" }))}`);
    receiver.remove();
    const answers = new Set(await Promise.all(held));
    report(`held messages once the receiver is gone: ${[...answers].map(String).join(", ")}`);

    parent.postMessage(lines, "*");
})();
