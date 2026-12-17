(async () => {
    const host = "org.ladybird.test_host";
    const lines = [];
    const describe = promise =>
        promise.then(
            value => `resolved ${JSON.stringify(value)}`,
            error => `rejected: ${error.message}`
        );
    const describeThrow = callback => {
        try {
            callback();
            return "no exception";
        } catch (error) {
            return `${error.name}: ${error.message}`;
        }
    };
    const nextMessages = (port, count) =>
        new Promise(resolve => {
            const messages = [];
            const listener = message => {
                messages.push(message);
                if (messages.length < count) return;
                port.onMessage.removeListener(listener);
                resolve(messages);
            };
            port.onMessage.addListener(listener);
        });
    const exchange = async (port, message, count = 1) => {
        const messages = nextMessages(port, count);
        port.postMessage(message);
        return await messages;
    };
    const browserDisconnect = port =>
        new Promise(resolve =>
            port.onDisconnect.addListener(disconnected =>
                resolve(`same port ${disconnected === port}, error ${port.error && port.error.message}`)
            )
        );
    const chromeDisconnect = port =>
        new Promise(resolve =>
            port.onDisconnect.addListener(() => resolve(`lastError ${chrome.runtime.lastError?.message}`))
        );

    lines.push(
        `API: ${typeof browser.runtime.connectNative}, ${typeof browser.runtime.sendNativeMessage}, ${typeof browser.runtime.onConnectNative}`
    );

    const port = browser.runtime.connectNative(host);
    lines.push(`browser port: name ${port.name}, error ${port.error}`);
    lines.push(`arguments: ${JSON.stringify(await exchange(port, { command: "arguments" }))}`);
    lines.push(
        `host of the second directory: ${await describe(browser.runtime.sendNativeMessage("org.ladybird.second_host", { command: "arguments" }))}`
    );
    lines.push(
        `echo: ${JSON.stringify(await exchange(port, { text: "h\u00e9llo \u2603 \u{1f510}", list: [1, null, true] }))}`
    );
    lines.push(`echo of a string: ${JSON.stringify(await exchange(port, "text"))}`);
    lines.push(`burst: ${JSON.stringify(await exchange(port, { command: "burst" }, 3))}`);
    const [split] = await exchange(port, { command: "split" });
    lines.push(`split: ${split.split.length} characters`);

    const marker = crypto.randomUUID().replaceAll("-", "");
    lines.push(`mark: ${JSON.stringify(await exchange(port, { command: "mark-end", marker }))}`);
    lines.push(
        `before disconnect: ${await describe(browser.runtime.sendNativeMessage(host, { command: "has-ended", marker }))}`
    );
    port.disconnect();
    lines.push(`postMessage after disconnect: ${describeThrow(() => port.postMessage("hello"))}`);
    const hasEnded = async marker => {
        for (let attempt = 0; attempt < 100; ++attempt) {
            if ((await browser.runtime.sendNativeMessage(host, { command: "has-ended", marker })).ended) return true;
        }
        return false;
    };
    lines.push(`the host ended after disconnect: ${await hasEnded(marker)}`);

    const exitingPort = browser.runtime.connectNative(host);
    const exited = browserDisconnect(exitingPort);
    exitingPort.postMessage({ command: "exit" });
    lines.push(`browser exit: ${await exited}`);
    lines.push(`browser postMessage after exit: ${describeThrow(() => exitingPort.postMessage("hello"))}`);

    for (const command of ["invalid", "too-long"]) {
        const failingPort = browser.runtime.connectNative(host);
        const failed = browserDisconnect(failingPort);
        failingPort.postMessage({ command });
        lines.push(`browser ${command}: ${await failed}`);
    }

    const ignoringPort = browser.runtime.connectNative(host);
    const [{ pid: ignoringPid }] = await exchange(ignoringPort, { command: "ignore-end" });
    ignoringPort.disconnect();
    const silentPort = browser.runtime.connectNative(host);
    const silentClosed = browserDisconnect(silentPort);
    const [{ pid: silentPid }] = await exchange(silentPort, { command: "close-output" });
    lines.push(`browser closed output: ${await silentClosed}`);
    const deafPort = browser.runtime.connectNative(host);
    let deafHasClosed = false;
    deafPort.onDisconnect.addListener(() => (deafHasClosed = true));
    const deafClosed = browserDisconnect(deafPort);
    const [{ pid: deafPid }] = await exchange(deafPort, { command: "close-input" });
    while (!deafHasClosed) {
        deafPort.postMessage("unread");
        await new Promise(resolve => setTimeout(resolve));
    }
    lines.push(`browser closed input: ${await deafClosed}`);
    const runs = async pid => {
        const deadline = performance.now() + 10000;
        while (performance.now() < deadline) {
            if (!(await browser.runtime.sendNativeMessage(host, { command: "is-running", pid })).running) return false;
        }
        return true;
    };
    lines.push(`the host that ignored the end of its input runs: ${await runs(ignoringPid)}`);
    lines.push(`the host that closed its output runs: ${await runs(silentPid)}`);
    lines.push(`the host that closed its input runs: ${await runs(deafPid)}`);

    const delegatingPort = browser.runtime.connectNative(host);
    const delegatingClosed = browserDisconnect(delegatingPort);
    await exchange(delegatingPort, { command: "delegate" });
    const workerMarker = crypto.randomUUID().replaceAll("-", "");
    const workerMarked = exchange(delegatingPort, { command: "mark-end", marker: workerMarker });
    const workerAnswer = workerMarked.then(messages => JSON.stringify(messages));
    lines.push(`the worker of a host that exited: ${await Promise.race([workerAnswer, delegatingClosed])}`);
    delegatingPort.disconnect();
    lines.push(`the worker ended after disconnect: ${await hasEnded(workerMarker)}`);

    lines.push(`browser sendNativeMessage: ${await describe(browser.runtime.sendNativeMessage(host, { a: 1 }))}`);
    lines.push(
        `browser sendNativeMessage of a lone surrogate: ${await browser.runtime.sendNativeMessage(host, "\ud800").then(
            () => "resolved",
            () => "rejected"
        )}`
    );
    lines.push(
        `host with capital letters: ${await describe(browser.runtime.sendNativeMessage("org.ladybird.Capital_Host", { command: "arguments" }))}`
    );
    lines.push(
        `browser sendNativeMessage exit: ${await describe(browser.runtime.sendNativeMessage(host, { command: "exit" }))}`
    );
    for (const name of ["com.example.app", "org.ladybird.other_host", "org.ladybird.missing_host"]) {
        lines.push(`browser ${name}: ${await browserDisconnect(browser.runtime.connectNative(name))}`);
        lines.push(`browser sendNativeMessage ${name}: ${await describe(browser.runtime.sendNativeMessage(name, {}))}`);
    }
    lines.push(`browser bad name: ${describeThrow(() => browser.runtime.connectNative("com example"))}`);

    const chromePort = chrome.runtime.connectNative(host);
    lines.push(`chrome echo: ${JSON.stringify(await exchange(chromePort, { b: 2 }))}`);
    const chromeExited = chromeDisconnect(chromePort);
    chromePort.postMessage({ command: "exit" });
    lines.push(`chrome exit: ${await chromeExited}`);
    await new Promise(resolve =>
        chrome.runtime.sendNativeMessage(host, { c: 3 }, response => {
            lines.push(
                `chrome sendNativeMessage: ${JSON.stringify(response)}, lastError ${chrome.runtime.lastError?.message}`
            );
            resolve();
        })
    );
    for (const name of ["com.example.app", "org.ladybird.other_host", "org.ladybird.missing_host", "com example"]) {
        lines.push(`chrome ${name}: ${await chromeDisconnect(chrome.runtime.connectNative(name))}`);
        await new Promise(resolve =>
            chrome.runtime.sendNativeMessage(name, {}, response => {
                lines.push(
                    `chrome sendNativeMessage ${name}: ${response}, lastError ${chrome.runtime.lastError?.message}`
                );
                resolve();
            })
        );
    }
    lines.push(`chrome promise: ${await describe(chrome.runtime.sendNativeMessage("com.example.app", {}))}`);
    parent.postMessage(lines, "*");
})();
