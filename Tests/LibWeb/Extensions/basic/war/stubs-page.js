// Reports what the stubs of the namespaces that the browser has no feature for yet answer, in both namespaces.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    const settle = async promise => {
        try {
            return `resolves ${JSON.stringify(await promise)}`;
        } catch (error) {
            return `rejects ${error.message}`;
        }
    };
    const isEvent = event =>
        ["addListener", "removeListener", "hasListener"].every(name => typeof event?.[name] === "function");

    for (const name of [
        "notifications",
        "contextMenus",
        "menus",
        "commands",
        "windows",
        "idle",
        "management",
        "topSites",
        "privacy",
        "browserAction",
    ])
        report(`${name}: ${typeof browser[name]}`);

    // Reading the current theme and listening for changes need no theme permission.
    report(`theme.getCurrent(): ${await settle(browser.theme?.getCurrent())}`);
    report(`theme.onUpdated: ${isEvent(browser.theme?.onUpdated)}`);
    report(`theme.update without permission: ${typeof browser.theme?.update}`);

    const identities = browser.contextualIdentities;
    report(`contextualIdentities.query(): ${await settle(identities?.query({}))}`);
    // Sidebery asks for both lists alongside the identities when it opens its sidebar.
    for (const name of ["getSupportedColors", "getSupportedIcons"]) {
        const choices = await identities?.[name]?.();
        const fromCallback = await new Promise(resolve => {
            if (chrome.contextualIdentities?.[name]) chrome.contextualIdentities[name](resolve);
            else resolve();
        });
        report(`${name}(): ${JSON.stringify(choices)}, callback: ${JSON.stringify(fromCallback)}`);
        report(`${name}(true): ${await settle(identities?.[name]?.(true))}`);
    }
    report(`query by name: ${await settle(chrome.contextualIdentities?.query({ name: "work" }))}`);
    report(`get default store: ${await settle(identities?.get("firefox-default"))}`);
    report(`remove unknown container: ${await settle(identities?.remove("firefox-container-1"))}`);
    report(`create container: ${await settle(identities?.create({ name: "work", icon: "briefcase", color: "blue" }))}`);
    report(
        `contextualIdentities events: ${["onCreated", "onUpdated", "onRemoved"].every(name => isEvent(identities?.[name]))}`
    );

    const groups = browser.tabGroups;
    report(`tabGroups.query(): ${await settle(groups?.query({}))}`);
    report(`tabGroups.query(color): ${await settle(chrome.tabGroups?.query({ color: "blue" }))}`);
    report(`invalid group color: ${await settle(groups?.query({ color: "silver" }))}`);
    report(`tabGroups.get(): ${await settle(groups?.get(42))}`);
    report(`tabGroups.move(): ${await settle(groups?.move(42, { index: 0 }))}`);
    report(`tabGroups.update(): ${await settle(groups?.update(42, { title: "Work" }))}`);
    report(
        `tabGroups events: ${["onCreated", "onUpdated", "onRemoved", "onMoved"].every(name => isEvent(groups?.[name]))}`
    );

    const omnibox = browser.omnibox;
    report(`omnibox suggestion: ${omnibox?.setDefaultSuggestion({ description: "Search" })}`);
    try {
        chrome.omnibox?.setDefaultSuggestion({});
    } catch (error) {
        report(`missing description: ${error.name}`);
    }
    for (const [label, args] of [
        ["extra field", [{ description: "Search", content: "query" }]],
        ["extra argument", [{ description: "Search" }, null]],
    ]) {
        try {
            omnibox.setDefaultSuggestion(...args);
            report(`omnibox ${label}: accepted`);
        } catch (error) {
            report(`omnibox ${label}: ${error.name}`);
        }
    }
    const inputEvents = [
        "onInputStarted",
        "onInputChanged",
        "onInputEntered",
        "onInputCancelled",
        "onDeleteSuggestion",
    ];
    report(`omnibox events: ${inputEvents.every(name => isEvent(omnibox?.[name]))}`);
    report(`omnibox disposition: ${omnibox?.OnInputEnteredDisposition.NEWBACKGROUNDTAB}`);

    report(
        `notifications events: ${["onClicked", "onButtonClicked", "onClosed", "onShown"].every(name => isEvent(browser.notifications[name]))}`
    );

    report(`contextMenus.onClicked: ${isEvent(browser.contextMenus.onClicked)}`);

    report(`commands.getAll(): ${await settle(browser.commands.getAll())}`);
    report(`commands.update(): ${await settle(browser.commands.update({ name: "x", shortcut: "Ctrl+Shift+Y" }))}`);
    report(`commands.onCommand: ${isEvent(browser.commands.onCommand)}`);

    report(
        `windows.WINDOW_ID_NONE: ${browser.windows.WINDOW_ID_NONE}, WINDOW_ID_CURRENT: ${browser.windows.WINDOW_ID_CURRENT}`
    );
    const tab = await browser.tabs.getCurrent();
    report(`no group: ${groups?.TAB_GROUP_ID_NONE === tab.groupId}, color: ${groups?.Color.BLUE}`);
    report(`chrome.theme.getCurrent(window): ${await settle(chrome.theme?.getCurrent(tab.windowId))}`);
    report(`theme.getCurrent(unknown window): ${await settle(browser.theme?.getCurrent(999999999))}`);
    // NB: Other tests open windows at the same time, so the IDs and the number of windows vary.
    const describeWindow = window =>
        `the tab's window ${window.id === tab.windowId}, ${window.type}, ${window.state}, incognito ${window.incognito}`;
    report(`windows.getCurrent(): ${describeWindow(await browser.windows.getCurrent())}`);
    const ownWindow = await browser.windows.get(tab.windowId, { populate: true });
    report(`windows.get() of the tab's window: ${describeWindow(ownWindow)}, tabs ${ownWindow.tabs.length}`);
    report(`windows.get(999999999): ${await settle(browser.windows.get(999999999))}`);
    report(
        `windows.getAll(): has the tab's window ${(await browser.windows.getAll()).some(window => window.id === tab.windowId)}`
    );
    // NB: A window that no UI reported is a tab, which a popup window cannot be.
    report(`windows.create() of a popup: ${await settle(browser.windows.create({ type: "popup" }))}`);
    report(
        `windows events: ${["onCreated", "onRemoved", "onFocusChanged", "onBoundsChanged"].every(name => isEvent(browser.windows[name]))}`
    );
    // NB: The extension has the permissions of its manifest, and asks for none other.
    const permissions = [
        ["contains", { permissions: ["storage"] }],
        ["contains", { permissions: ["storage", "cookies"] }],
        ["contains", { origins: ["*://a.webrequest.localhost/*"] }],
        ["contains", { origins: ["*://a.contentscript.localhost/*"] }],
        ["contains", { origins: ["https://example.com/*"] }],
        ["contains", { origins: ["not a pattern"] }],
        ["request", { permissions: ["storage"] }],
        ["request", { permissions: ["cookies"] }],
        ["remove", { permissions: ["storage"] }],
    ];
    for (const [name, argument] of permissions)
        report(
            `permissions.${name}(${JSON.stringify(argument)}): ${await settle(browser.permissions[name](argument))}`
        );
    report(
        `chrome.permissions.contains() with a callback: ${await new Promise(resolve => chrome.permissions.contains({ permissions: ["alarms"] }, resolve))}`
    );
    const all = await browser.permissions.getAll();
    report(
        `permissions.getAll(): ${all.permissions.includes("storage")}, ${all.origins.includes("*://*.contentscript.localhost/*")}`
    );
    report(`permissions events: ${isEvent(browser.permissions.onAdded) && isEvent(browser.permissions.onRemoved)}`);
    // NB: The arguments of a listener with a filter are serialized once, which runs code of the extension once.
    let toJSONCalls = 0;
    Array.prototype.toJSON = function () {
        ++toJSONCalls;
        return Array.from(this);
    };
    const filteredListener = () => {};
    browser.webRequest.onBeforeRequest.addListener(filteredListener, { urls: ["*://nothing.invalid/*"] });
    delete Array.prototype.toJSON;
    report(`toJSON calls of webRequest.onBeforeRequest.addListener(): ${toJSONCalls}`);
    browser.webRequest.onBeforeRequest.removeListener(filteredListener);
    // NB: Events that never fire take listeners.
    const listener = () => {};
    chrome.tabs.onReplaced.addListener(listener);
    report(`tabs.onReplaced has the listener: ${chrome.tabs.onReplaced.hasListener(listener)}`);
    const inert = {
        tabs: ["onReplaced", "onMoved", "onAttached", "onDetached", "onHighlighted", "onZoomChange", "onActiveChanged"],
        runtime: ["onSuspend", "onRestartRequired", "onMessageExternal", "onConnectExternal"],
        extension: ["onRequest", "onRequestExternal"],
        notifications: ["onPermissionLevelChanged", "onShowSettings"],
    };
    for (const [namespace, names] of Object.entries(inert))
        report(
            `${namespace} events: ${names.every(name => isEvent(chrome[namespace][name]) && isEvent(browser[namespace][name]))}`
        );

    report(`idle.queryState(): ${await settle(browser.idle.queryState(60))}`);
    report(`idle.setDetectionInterval(): ${browser.idle.setDetectionInterval(60)}`);
    report(`idle.onStateChanged: ${isEvent(browser.idle.onStateChanged)}`);
    report(`idle.queryState() callback: ${await new Promise(resolve => chrome.idle.queryState(15, resolve))}`);
    for (const method of ["queryState", "setDetectionInterval"]) {
        const invalid = [[], [null], [14], [15.5], ["60"], [Infinity], [60, true]];
        if (method === "setDetectionInterval") invalid.push([60, null]);
        function throws(api, args) {
            try {
                api.idle[method](...args);
            } catch (error) {
                return error instanceof TypeError;
            }
            return false;
        }
        report(`idle.${method}() throws: ${invalid.every(args => throws(browser, args) && throws(chrome, args))}`);
        report(
            `idle.${method}() large interval: ${throws(chrome, [2 ** 31])}, ${typeof (await browser.idle[method](2 ** 31))}`
        );
    }

    const self = await browser.management.getSelf();
    report(
        `management.getSelf(): ${self.id === browser.runtime.id}, ${self.name}, ${self.version}, ${self.type}, ${self.enabled}`
    );
    report(
        `management.getSelf().permissions: ${self.permissions.includes("storage")}, hosts: ${self.hostPermissions.length > 0}`
    );
    report(`management.getAll: ${typeof browser.management.getAll}`);
    report(`management.uninstallSelf(): ${await settle(browser.management.uninstallSelf())}`);

    const setting = browser.privacy.services.passwordSavingEnabled;
    report(`privacy.services.passwordSavingEnabled.get(): ${await settle(setting.get({}))}`);
    report(`privacy.services.passwordSavingEnabled.set(): ${await settle(setting.set({ value: true }))}`);
    // NB: The namespaces also have the objects of their enum types, which are no settings.
    const settingNames = namespace =>
        Object.keys(namespace)
            .filter(name => typeof namespace[name].get === "function")
            .sort();
    // NB: Extensions may control these, which extension-privacy-settings does while other tests run.
    const controllable = ["networkPredictionEnabled", "webRTCIPHandlingPolicy", "hyperlinkAuditingEnabled"];
    for (const [group, names] of Object.entries(browser.privacy)) {
        for (const name of settingNames(names).filter(name => !controllable.includes(name)))
            report(`privacy.${group}.${name}: ${await settle(browser.privacy[group][name].get({}))}`);
    }
    for (const name of settingNames(browser.browserSettings).filter(name => name !== "newTabPageOverride"))
        report(`browserSettings.${name}: ${await settle(browser.browserSettings[name].get({}))}`);
    report(
        `browserSettings.verticalTabs.set(): ${await settle(chrome.browserSettings.verticalTabs.set({ value: true }))}`
    );

    report(`browserAction.getTitle(): ${await settle(browser.browserAction.getTitle({}))}`);
    report(`browserAction.getPopup(): ${await settle(browser.browserAction.getPopup({}))}`);
    report(`browserAction.onClicked: ${isEvent(browser.browserAction.onClicked)}`);
    report(`pageAction.show(): ${await settle(browser.pageAction.show(tab.id))}`);
    report(`pageAction.isShown(): ${await settle(browser.pageAction.isShown({ tabId: tab.id }))}`);
    report(`pageAction.getTitle(): ${await settle(browser.pageAction.getTitle({ tabId: tab.id }))}`);
    report(`pageAction.onClicked: ${isEvent(browser.pageAction.onClicked)}`);

    report(`storage.managed.get(): ${await settle(browser.storage.managed.get())}`);
    report(`storage.managed.onChanged: ${isEvent(browser.storage.managed.onChanged)}`);
    const managed = chrome.storage.managed;
    await new Promise(resolve =>
        managed.get(null, items => {
            report(
                `chrome.storage.managed.get: ${JSON.stringify(items)}, lastError: ${chrome.runtime.lastError?.message}`
            );
            resolve();
        })
    );
    const defaults = { list: ["a"], enabled: false };
    const settings = await managed.get(defaults).catch(() => null);
    report(`managed defaults: ${JSON.stringify(settings)}, copied: ${settings?.list !== defaults.list}`);
    for (const [area, method, ...args] of [
        [managed, "get", ["key"]],
        [managed, "getKeys"],
        [browser.storage.managed, "getKeys"],
        [managed, "getBytesInUse", ["key"]],
        [browser.storage.managed, "getBytesInUse"],
        [managed, "getBytesInUse", {}],
        [managed, "set", { key: true }],
        [browser.storage.managed, "remove", "key"],
        [managed, "clear"],
        [managed, "get", "key"],
    ]) {
        const name = area === managed ? "chrome" : "browser";
        const result = await settle(Promise.resolve().then(() => area[method](...args)));
        report(`${name}.storage.managed.${method}(${args.map(arg => JSON.stringify(arg)).join()}): ${result}`);
    }
    for (const url of ["https://example.com/goodbye", "", "ftp://example.com/"])
        report(`runtime.setUninstallURL("${url}"): ${await settle(browser.runtime.setUninstallURL(url))}`);
    await new Promise(resolve =>
        chrome.windows.getCurrent(window => {
            report(
                `chrome.windows.getCurrent(callback): ${window.id === tab.windowId}, lastError: ${chrome.runtime.lastError}`
            );
            resolve();
        })
    );
    await new Promise(resolve =>
        chrome.windows.get(999999999, () => {
            report(`chrome.windows.get(999999999, callback): lastError: ${chrome.runtime.lastError.message}`);
            resolve();
        })
    );

    // NB: The stubs keep working when the page changes the built-ins.
    Promise.prototype.then = () => {
        throw new Error("changed");
    };
    JSON.stringify = () => "changed";
    browser.runtime.getURL = () => "changed";
    let calledBack = false;
    chrome.browserAction.getPopup({}, popup => {
        calledBack = popup;
        parent.postMessage(lines.concat([`after the page changed built-ins: ${calledBack}`]), "*");
    });
})();
