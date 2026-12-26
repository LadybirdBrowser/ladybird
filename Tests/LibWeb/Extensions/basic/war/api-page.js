// Reports what the extension's API gives this page, a frame of its own origin, and a web page that it embeds, whose
// URL the fragment names.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    const failure = async promise => {
        try {
            await promise;
            return "fulfilled";
        } catch (error) {
            return error.message;
        }
    };

    report(`typeof browser: ${typeof browser}, typeof chrome: ${typeof chrome}, same: ${browser === chrome}`);
    report(`runtime.id: ${browser.runtime.id}`);
    report(`runtime.getURL(): ${browser.runtime.getURL("/war/page.html")}`);
    const script = browser.runtime.getManifest().background.scripts[0];
    report(`runtime.getURL() of a manifest URL: ${browser.runtime.getURL(script) === script}`);
    for (const path of ["war/page.html", "", "https://example.com/x", "//example.com/x", "../../x", "a?b#c"])
        report(`runtime.getURL(${JSON.stringify(path)}): ${browser.runtime.getURL(path)}`);
    for (const path of [undefined, 1]) {
        try {
            report(`runtime.getURL(${path}): ${browser.runtime.getURL(path)}`);
        } catch (error) {
            report(`runtime.getURL(${path}): ${error.name}`);
        }
    }
    report(`runtime.getManifest().name: ${browser.runtime.getManifest().name}`);
    report(`runtime.getManifest() is a copy: ${browser.runtime.getManifest() !== browser.runtime.getManifest()}`);
    report(`i18n.getMessage("greeting"): ${browser.i18n.getMessage("greeting", "extension")}`);
    report(`i18n.getMessage with a missing substitution: ${browser.i18n.getMessage("greeting", new Array(1))}`);
    report(`i18n.getMessage("price"): ${browser.i18n.getMessage("price")}`);
    report(`i18n.getMessage("@@extension_id"): ${browser.i18n.getMessage("@@extension_id")}`);
    report(`i18n.getMessage("missing"): "${browser.i18n.getMessage("missing")}"`);
    report(`i18n.getMessage with markup: ${browser.i18n.getMessage("markup", "<text>")}`);
    const escaped = chrome.i18n.getMessage("markup", ["<text>"], { escapeLt: true });
    report(`i18n.getMessage with escapeLt: ${escaped}`);
    for (const args of [[], [123], [null], ["markup", [], { escapeLt: 1 }], ["markup", [], { invalid: true }]]) {
        try {
            browser.i18n.getMessage(...args);
        } catch (error) {
            report(`invalid message arguments ${JSON.stringify(args)}: ${error.name}`);
        }
    }
    const language = await browser.i18n.detectLanguage("123");
    report(`i18n.detectLanguage(): ${JSON.stringify(language)}`);
    const longSample = "\n".repeat(4095) + "🔎".repeat(100000);
    const longResult = await new Promise(resolve => chrome.i18n.detectLanguage(longSample, resolve));
    report(`chrome.i18n.detectLanguage(callback): ${JSON.stringify(longResult)}`);
    try {
        browser.i18n.detectLanguage(123);
    } catch (error) {
        report(`i18n.detectLanguage(123): ${error.name}`);
    }
    const acceptLanguages = await browser.i18n.getAcceptLanguages();
    report(
        `i18n.getAcceptLanguages(): ${acceptLanguages.length > 0 && acceptLanguages.join() === navigator.languages.join()}, a copy: ${acceptLanguages !== navigator.languages}`
    );
    const systemLanguages = await browser.i18n.getPreferredSystemLanguages();
    report(
        `i18n.getPreferredSystemLanguages(): ${JSON.stringify(systemLanguages)}, runtime.getVersion(): ${browser.runtime.getVersion()}`
    );
    const chromeLanguages = await new Promise(resolve => chrome.i18n.getAcceptLanguages(resolve));
    report(`chrome.i18n.getAcceptLanguages(callback): ${chromeLanguages.join() === navigator.languages.join()}`);

    const info = await browser.runtime.getPlatformInfo();
    report(`runtime.getPlatformInfo(): ${typeof info.os} ${typeof info.arch}`);
    report(`runtime.getPlatformInfo(1): ${await failure(browser.runtime.getPlatformInfo(1))}`);
    await new Promise(resolve => {
        const result = browser.runtime.getPlatformInfo(value => {
            report(`callback: ${value.arch === info.arch}, lastError: ${browser.runtime.lastError}`);
            resolve();
        });
        report(`callback return: ${typeof result}`);
    });
    await new Promise(resolve => {
        browser.tabs.get(999999999, (...args) => {
            report(`failed callback: ${args.length}, lastError: ${browser.runtime.lastError.message}`);
            resolve();
        });
    });
    report(`after callback: ${browser.runtime.lastError}`);
    for (const args of [[], [{ unknown: true }], [{ z: 1, a: 2 }], [{ openerId: 5 }], [() => {}]]) {
        try {
            browser.tabs.query(...args);
            report("accepted query");
        } catch (error) {
            report(`invalid query: ${error.name}: ${error.message}`);
        }
    }
    const visible = await browser.tabs.query({
        hidden: false,
        groupId: -1,
        splitViewId: -1,
        autoDiscardable: true,
        frozen: false,
        screen: false,
    });
    report(
        `tab defaults: group ${visible[0].groupId}, split view ${visible[0].splitViewId}, autoDiscardable ${visible[0].autoDiscardable}, frozen ${visible[0].frozen}`
    );
    report(`SPLIT_VIEW_ID_NONE: ${browser.tabs.SPLIT_VIEW_ID_NONE}`);
    report(`visible tabs: ${visible.length > 0}, hidden tabs: ${(await browser.tabs.query({ hidden: true })).length}`);
    for (const invoke of [
        () => browser.runtime.getManifest(() => {}),
        () => browser.contentScripts.register({}, () => {}),
    ]) {
        try {
            invoke();
            report("accepted callback");
        } catch (error) {
            report(`unexpected callback: ${error.name}`);
        }
    }
    report(`runtime.nothing: ${typeof browser.runtime.nothing}`);
    for (const [name, ...args] of [
        ["runtime.getVersion", null],
        ["runtime.getURL", "icon.png", {}],
        ["extension.getURL", "icon.png", null],
        ["extension.getBackgroundPage", undefined],
        ["i18n.getUILanguage", "en"],
        ["runtime.getBackgroundPage", {}],
        ["runtime.getBrowserInfo", {}],
        ["runtime.getPlatformInfo", null, null],
        ["extension.isAllowedIncognitoAccess", true],
        ["extension.isAllowedFileSchemeAccess", false],
        ["i18n.getAcceptLanguages", {}],
        ["i18n.getPreferredSystemLanguages", {}],
        ["management.getSelf", "an-id"],
    ]) {
        const [namespace, method] = name.split(".");
        try {
            await browser[namespace][method](...args);
            report(`${name} accepted extra arguments`);
        } catch {
            report(`${name} rejected extra arguments`);
        }
    }
    const withNull = await browser.runtime.getBrowserInfo(null);
    const withUndefined = await browser.i18n.getAcceptLanguages(undefined);
    report(`omitted callbacks: ${withNull.name}, languages: ${withUndefined.length > 0}`);
    const browserInfo = await browser.runtime.getBrowserInfo();
    report(
        `runtime.getBrowserInfo(): ${browserInfo.name}, ${browserInfo.vendor}, version: ${browserInfo.version.length > 0}`
    );
    report(`chrome.runtime.getBrowserInfo: ${typeof chrome.runtime.getBrowserInfo}`);
    const chromeInfo = await new Promise(resolve => chrome.runtime.getBrowserInfo(resolve));
    report(
        `browser build ID: ${typeof browserInfo.buildID === "string" && browserInfo.buildID.length > 0}, same in chrome: ${chromeInfo.buildID === browserInfo.buildID}`
    );
    await new Promise(resolve =>
        chrome.runtime.getPlatformInfo(info => {
            report(`chrome callback: ${typeof info.os}, lastError: ${chrome.runtime.lastError}`);
            resolve();
        })
    );
    await new Promise(resolve =>
        chrome.runtime.getPlatformInfo(1, () => {
            report(`chrome callback of a failed call: lastError: ${chrome.runtime.lastError.message}`);
            resolve();
        })
    );

    const frame = document.createElement("iframe");
    document.body.appendChild(frame);
    const frameInfo = await frame.contentWindow.browser.runtime.getPlatformInfo();
    report(`about:blank frame: ${typeof frameInfo.os}`);

    const webPage = new Promise(resolve => addEventListener("message", event => resolve(event.data), { once: true }));
    const webFrame = document.createElement("iframe");
    webFrame.src = decodeURIComponent(location.hash.substring(1));
    document.body.appendChild(webFrame);
    report(await webPage);

    // A filter or options of the wrong shape throw at once, and a listener that the Hub refuses is not added.
    const onBeforeRequest = browser.webRequest.onBeforeRequest;
    const listener = () => {};
    for (const [filter, options] of [[{}], [{ urls: "<all_urls>" }], [{ urls: ["<all_urls>"] }, "blocking"]]) {
        try {
            onBeforeRequest.addListener(listener, filter, options);
            report(`webRequest addListener(${JSON.stringify(filter)}): added`);
        } catch (error) {
            report(`webRequest addListener(${JSON.stringify(filter)}, ${options}): ${error.name}`);
        }
    }
    onBeforeRequest.addListener(listener, { urls: ["not a pattern"] });
    report(`webRequest hasListener() before the Hub refuses: ${onBeforeRequest.hasListener(listener)}`);
    // NB: The Hub answers in order, so it refused the listener before it answers this.
    await browser.runtime.sendMessage({ kind: "ping" });
    report(`webRequest hasListener() after the Hub refuses: ${onBeforeRequest.hasListener(listener)}`);

    report(
        `background page sees a color scheme change: ${await browser.runtime.sendMessage({ kind: "colorSchemeChange" })}`
    );

    // NB: The API does not use the built-ins of the page, which the page can change.
    delete Array.prototype[Symbol.iterator];
    delete Array.prototype.pop;
    delete RegExp.prototype[Symbol.replace];
    RegExp.prototype.exec = () => {
        throw new Error("exec");
    };
    report(`without built-ins: ${browser.i18n.getMessage("greeting", ["$1 $$"])} ${browser.i18n.getMessage("price")}`);
    await new Promise(resolve =>
        chrome.runtime.getPlatformInfo(info => {
            report(`without built-ins: chrome callback: ${typeof info.os}`);
            resolve();
        })
    );

    parent.postMessage(lines, "*");
})();
