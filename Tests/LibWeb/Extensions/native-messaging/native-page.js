// Asks for a native application in both namespaces, and tells the test that framed this page what each answers, as no
// native application is ever found.
(async () => {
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
    lines.push(
        `API: ${typeof browser.runtime.connectNative}, ${typeof browser.runtime.sendNativeMessage}, ${typeof browser.runtime.onConnectNative}`
    );

    const browserPort = browser.runtime.connectNative("com.example.app");
    lines.push(`browser port: name ${browserPort.name}, error ${browserPort.error}`);
    await new Promise(resolve =>
        browserPort.onDisconnect.addListener(port => {
            lines.push(`browser onDisconnect: same port ${port === browserPort}, error ${port.error?.message}`);
            resolve();
        })
    );
    lines.push(`browser postMessage after: ${describeThrow(() => browserPort.postMessage("hello"))}`);
    lines.push(
        `browser sendNativeMessage: ${await describe(browser.runtime.sendNativeMessage("com.example.app", {}))}`
    );
    lines.push(`browser bad name: ${describeThrow(() => browser.runtime.connectNative("com example"))}`);

    const chromePort = chrome.runtime.connectNative("com.example.app");
    await new Promise(resolve =>
        chromePort.onDisconnect.addListener(() => {
            lines.push(`chrome onDisconnect: lastError ${chrome.runtime.lastError?.message}`);
            resolve();
        })
    );
    await new Promise(resolve =>
        chrome.runtime.sendNativeMessage("com.example.app", {}, response => {
            lines.push(`chrome sendNativeMessage: ${response}, lastError ${chrome.runtime.lastError?.message}`);
            resolve();
        })
    );
    lines.push(`chrome promise: ${await describe(chrome.runtime.sendNativeMessage("com.example.app", {}))}`);
    const badPort = chrome.runtime.connectNative("Com.Example");
    await new Promise(resolve =>
        badPort.onDisconnect.addListener(() => {
            lines.push(`chrome bad name: lastError ${chrome.runtime.lastError?.message}`);
            resolve();
        })
    );
    parent.postMessage(lines, "*");
})();
