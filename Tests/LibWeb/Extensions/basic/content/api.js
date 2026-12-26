// A content script that tells what it sees of the API of content scripts, and answers tabs.sendMessage() of the
// extension's pages. It runs in the pages whose path has "api" in it, and in their frames, and tells the window that
// opened the page.
(async () => {
    const isTop = window === window.top;
    const lines = [];
    const report = line => lines.push(line);
    const describe = async promise => {
        try {
            return JSON.stringify(await promise);
        } catch (error) {
            return `error: ${error.message}`;
        }
    };

    const extensionOrigin = new URL(browser.runtime.getURL("")).origin;
    browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
        if (message?.answerFrom !== (isTop ? "top" : "frame")) return;
        sendResponse({
            answer: isTop ? "top" : "frame",
            fromExtensionPage: sender.url.startsWith(browser.runtime.getURL("")),
            senderId: sender.id === browser.runtime.id,
            senderDocumentId: typeof sender.documentId,
            senderOrigin: sender.origin === extensionOrigin,
        });
    });

    browser.runtime.onConnect.addListener(port => {
        port.onMessage.addListener(message =>
            port.postMessage({
                answer: isTop ? "top" : "frame",
                message,
                name: port.name,
                fromExtensionPage: port.sender.url.startsWith(browser.runtime.getURL("")),
                senderDocumentId: typeof port.sender.documentId,
                senderOrigin: port.sender.origin === extensionOrigin,
            })
        );
    });

    const echo = await browser.runtime.sendMessage({ kind: "echo", value: "hello" });
    const { sender } = echo;

    if (isTop) {
        report(`browser: ${Object.keys(browser).sort().join(", ")}`);
        report(`runtime: ${Object.keys(browser.runtime).sort().join(", ")}`);
        report(`chrome: ${Object.keys(chrome).sort().join(", ")}`);
        report(`getURL: ${browser.runtime.getURL("page.html")}`);
        report(`i18n: ${browser.i18n.getMessage("greeting", "content script")}`);
        report(`i18n.detectLanguage(): ${await describe(browser.i18n.detectLanguage("123"))}`);
        const acceptLanguages = await browser.i18n.getAcceptLanguages();
        report(`i18n.getAcceptLanguages(): ${acceptLanguages.join() === navigator.languages.join()}`);
        report(
            `i18n.getPreferredSystemLanguages(): ${JSON.stringify(await browser.i18n.getPreferredSystemLanguages())}`
        );
        report(`echo: ${echo.message}`);
        report(
            `sender: id ${sender.id === browser.runtime.id}, url ${sender.url === location.href}, frameId ${sender.frameId}, origin ${sender.origin === location.origin}`
        );
        report(
            `sender tab: ${typeof sender.tab.id}, url ${sender.tab.url === location.href ? "of the page" : sender.tab.url}`
        );
        const key = `content-script ${location.href}`;
        await browser.storage.local.set({ [key]: "stored" });
        report(`storage: ${await describe(browser.storage.local.get(key).then(items => items[key]))}`);
        report(`storage.session: ${typeof browser.storage.session}`);
        // NB: The changes of storage.session do not reach content scripts, but those of storage.local after them do.
        const areas = [];
        const sessionKey = `content-script session ${location.href}`;
        const sawLocal = new Promise(resolve => {
            browser.storage.onChanged.addListener((changes, areaName) => {
                if (!(sessionKey in changes)) return;
                areas.push(areaName);
                if (areaName === "local") resolve();
            });
        });
        await browser.runtime.sendMessage({ kind: "setSessionThenLocal", key: sessionKey });
        await sawLocal;
        report(`storage areas that changed: ${areas.join(", ")}`);
        const manifest = browser.runtime.getManifest();
        report(`getManifest: ${manifest.name}`);
        const entry = manifest.content_scripts.find(script => script.css?.length);
        report(`content script URLs: ${entry.js[0]}, ${entry.css[0]}`);
        await browser.storage.local.remove(key);
        const port = browser.runtime.connect({ name: "echo:content script" });
        const echoed = new Promise(resolve => port.onMessage.addListener(resolve));
        port.postMessage("from a content script");
        const { echo: portEcho, senderTab, senderDocumentId, senderLifecycle } = await echoed;
        report(`port: ${portEcho}, sender tab ${senderTab}`);
        report(`port and message from same document: ${senderDocumentId === sender.documentId}`);
        report(`sender lifecycle: message ${sender.documentLifecycle}, port ${senderLifecycle}`);
        port.disconnect();
    } else {
        report(`frame sender: url ${sender.url === location.href}, frameId ${sender.frameId > 0}`);
        report(`frame lifecycle: ${sender.documentLifecycle}`);
    }
    window.top.opener.postMessage(
        { url: location.href, script: "api", lines, tabId: sender.tab.id, documentId: sender.documentId },
        "*"
    );
})();
