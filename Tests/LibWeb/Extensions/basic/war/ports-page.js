// Opens ports to the background page and to other pages of the extension, and reports what goes over them and when
// they close.
(async () => {
    const lines = [];
    const report = line => lines.push(line);

    // NB: Other copies of this page may run at the same time, and see the ports this one opens, so each copy names its
    //     ports with an ID of its own, and closes at once those that are not its own.
    const id = crypto.randomUUID();
    const portsToThisPage = [];
    let portToThisPageArrived;
    const portToThisPage = new Promise(resolve => (portToThisPageArrived = resolve));
    let closedEarlyArrived;
    const closedEarly = new Promise(resolve => (closedEarlyArrived = resolve));
    browser.runtime.onConnect.addListener(port => {
        if (port.name === `closer:${id}`) {
            const messages = [];
            port.onMessage.addListener(message => messages.push(message));
            port.onDisconnect.addListener(() => closedEarlyArrived(messages));
            return;
        }
        if (port.name !== `opener:${id}`) {
            port.disconnect();
            return;
        }
        portsToThisPage.push(port);
        portToThisPageArrived(port);
    });

    const messagesFromFrames = [];
    const waiters = [];
    addEventListener("message", event => {
        if (event.data?.id !== id) return;
        messagesFromFrames.push(event.data.message);
        for (const waiter of waiters.splice(0)) waiter();
    });
    const messageFromFrame = async message => {
        while (!messagesFromFrames.includes(message)) await new Promise(resolve => waiters.push(resolve));
    };
    const frame = fragment => {
        const iframe = document.createElement("iframe");
        iframe.src = `ports-receiver.html#${fragment}`;
        document.documentElement.appendChild(iframe);
        return iframe;
    };

    report(
        `API: connect ${typeof browser.runtime.connect}, onConnect ${typeof browser.runtime.onConnect}, connectNative ${typeof browser.runtime.connectNative}, sendNativeMessage ${typeof chrome.runtime.sendNativeMessage}`
    );

    for (const api of [browser, chrome]) {
        const missing = api.runtime.connect("missing@example.org");
        await new Promise(resolve =>
            missing.onDisconnect.addListener(port => {
                report(`missing receiver: ${port.error?.message}, lastError: ${api.runtime.lastError?.message}`);
                resolve();
            })
        );
        report(`after disconnect: ${api.runtime.lastError}`);
    }

    const checkConnect = (label, open) => {
        const result = api => {
            let port;
            try {
                port = open(api);
            } catch (error) {
                return String(error);
            }
            port.disconnect();
            return `port ${JSON.stringify(port.name)}`;
        };
        const throughBrowser = result(browser);
        const throughChrome = result(chrome);
        report(`${label}: ${throughBrowser}`);
        if (throughChrome !== throughBrowser) report(`chrome.${label}: ${throughChrome}`);
    };
    const tabId = (await browser.tabs.getCurrent()).id;
    for (const info of [42, "port", null, [], { name: 42 }, { unknown: true }, { name: null }]) {
        checkConnect(`runtime.connect with ${JSON.stringify(info)}`, api => api.runtime.connect(api.runtime.id, info));
        checkConnect(`tabs.connect with ${JSON.stringify(info)}`, api => api.tabs.connect(tabId, info));
    }
    checkConnect("runtime.connect(42)", api => api.runtime.connect(42));
    checkConnect("runtime.connect with no ID", api =>
        api.runtime.connect(null, { name: "test", includeTlsChannelId: true })
    );
    checkConnect("runtime.connect with bad TLS option", api => api.runtime.connect({ includeTlsChannelId: 1 }));
    checkConnect("runtime.connect with a Map", api => api.runtime.connect(new Map()));
    checkConnect("tabs.connect with a Date", api => api.tabs.connect(tabId, new Date(0)));
    checkConnect("tabs.connect with a string ID", api => api.tabs.connect(String(tabId)));
    checkConnect("tabs.connect with a negative ID", api => api.tabs.connect(-1));
    checkConnect("tabs.connect with extra options", api => api.tabs.connect(tabId, {}, { frameId: 0 }));
    checkConnect("tabs.connect with negative frame", api => api.tabs.connect(tabId, { frameId: -1 }));
    checkConnect("tabs.connect with bad document", api => api.tabs.connect(tabId, { documentId: 42 }));
    const hiddenName = Object.defineProperty({}, "name", { value: "hidden", enumerable: false });
    checkConnect("runtime.connect with an inherited name", api =>
        api.runtime.connect(api.runtime.id, Object.create({ name: "inherited" }))
    );
    checkConnect("runtime.connect with a non-enumerable name", api => api.runtime.connect(api.runtime.id, hiddenName));
    checkConnect("tabs.connect with an inherited name and frame", api =>
        api.tabs.connect(tabId, Object.create({ name: "inherited", frameId: -1 }))
    );

    const disconnects = new Map();
    const openPort = name => {
        const port = browser.runtime.connect({ name });
        disconnects.set(port, 0);
        port.onDisconnect.addListener(() => disconnects.set(port, disconnects.get(port) + 1));
        return port;
    };
    const nextMessage = port => new Promise(resolve => port.onMessage.addListener(resolve));
    const disconnected = port =>
        new Promise(resolve => {
            if (disconnects.get(port) > 0) resolve();
            else port.onDisconnect.addListener(() => resolve());
        });

    const local = browser.runtime.connect("", { name: `echo:${id}` });
    const localAnswer = new Promise(resolve => {
        local.onMessage.addListener(message => resolve(message.echo));
        local.onDisconnect.addListener(() => resolve(local.error?.message));
    });
    local.postMessage("local");
    report(`empty ID: ${await localAnswer}`);
    local.disconnect();

    // A port to the background page, which echoes what comes over it, and closes it when it gets "bye". The first
    // message goes before the port has its ID.
    const echo = openPort(`echo:${id}`);
    report(`name: ${echo.name === `echo:${id}`}, sender: ${echo.sender}, error: ${echo.error}`);
    let message = nextMessage(echo);
    echo.postMessage({ a: [1] });
    const describeEcho = data => JSON.stringify({ ...data, senderDocumentId: typeof data.senderDocumentId });
    report(`echo: ${describeEcho(await message)}`);
    message = nextMessage(echo);
    echo.postMessage("again");
    report(`echo again: ${describeEcho(await message)}`);
    message = nextMessage(echo);
    echo.postMessage([new Blob(["over the port"], { type: "text/plain" })]);
    const echoedBlob = (await message).echo[0];
    report(
        `blob: ${echoedBlob instanceof Blob ? `${echoedBlob.type} ${await echoedBlob.text()}` : JSON.stringify(echoedBlob)}`
    );
    echo.postMessage("bye");
    await disconnected(echo);
    report(`closed by the other end: error ${echo.error}`);
    try {
        echo.postMessage("after");
        report("postMessage after close: no error");
    } catch (error) {
        report(`postMessage after close: ${error.message}`);
    }

    // A port that this page closes, whose onDisconnect does not fire in this page.
    const closed = openPort(`echo:${id}`);
    closed.disconnect();
    closed.disconnect();

    const first = frame(`first:${id}`);
    const second = frame(`second:${id}`);
    await Promise.all([messageFromFrame("first"), messageFromFrame("second")]);
    const both = openPort(`both:${id}`);
    both.postMessage(1);
    both.postMessage(2);
    both.disconnect();
    for (const kind of ["first", "second"]) {
        const answer = () => messagesFromFrames.find(message => message.startsWith(`${kind}: `));
        while (!answer()) await new Promise(resolve => waiters.push(resolve));
        report(answer());
    }
    // The Hub can deliver the connection and the queued message after these frames have been detached.
    // The port still disconnects once all the other receivers have closed their ends.
    const late = openPort(`late:${id}`);
    late.postMessage("after removal");
    first.remove();
    second.remove();
    await disconnected(late);
    report(`disconnects with detached receivers: ${disconnects.get(late)}`);

    // The receiver's document goes away.
    const receiverFrame = frame(`receive:${id}`);
    await messageFromFrame("listening");
    const toReceiver = openPort(`receiver:${id}`);
    report(`from the receiver: ${await nextMessage(toReceiver)}`);
    receiverFrame.remove();
    await disconnected(toReceiver);
    report(`receiver went away: error ${toReceiver.error}`);

    // The opener's document goes away.
    const openerFrame = frame(`open:${id}`);
    const fromOpener = await portToThisPage;
    const sender = fromOpener.sender;
    report(`port from a frame: sender ${sender.id === browser.runtime.id}, url ${sender.url.endsWith(`#open:${id}`)}`);
    fromOpener.postMessage("hello from the page");
    await messageFromFrame("hello from the page");
    let fromOpenerDisconnects = 0;
    const openerGone = new Promise(resolve =>
        fromOpener.onDisconnect.addListener(() => {
            ++fromOpenerDisconnects;
            resolve();
        })
    );
    openerFrame.remove();
    await openerGone;
    report(`opener went away: error ${fromOpener.error}`);

    // A port that its opener posts on and closes before it has its ID.
    const closerFrame = frame(`close:${id}`);
    report(`posted before an early close: ${JSON.stringify(await closedEarly)}`);
    closerFrame.remove();

    // NB: A second onDisconnect would come before the answer of a later round trip to the background page.
    const last = openPort(`echo:${id}`);
    message = nextMessage(last);
    last.postMessage("last");
    await message;
    last.disconnect();
    report(
        `onDisconnect fired: ${[echo, closed, toReceiver].map(port => disconnects.get(port)).join(", ")}, ${fromOpenerDisconnects}`
    );
    report(`ports to this page: ${portsToThisPage.length}`);
    report(`onInstalled: ${JSON.stringify(await browser.runtime.sendMessage({ kind: "installed" }))}`);
    report(`onStartup fired: ${await browser.runtime.sendMessage({ kind: "started" })}`);
    report(
        `onUpdateAvailable: ${typeof browser.runtime.onUpdateAvailable.addListener}, reload: ${typeof browser.runtime.reload}`
    );
    parent.postMessage(lines, "*");
})();
