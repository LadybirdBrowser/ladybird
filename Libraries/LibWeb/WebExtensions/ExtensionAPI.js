// The API surface script of WebExtensions. It runs in each extension page before any script of the extension, and
// builds the `browser` and `chrome` objects. See ExtensionAPI.h for the native functions that it gets, which it keeps
// to itself.
//
// It runs in the same realm as the extension's own scripts, which can therefore change what it builds. That breaks
// only the extension itself, as the Hub checks everything that the page sends it. It keeps the built-in functions that
// it uses from before they can change, so that an extension that changes them for its own reasons still works. For the
// same reason, it uses no iterators, spread or destructuring of arrays, and no regular expressions.
// It gets the global object itself, as globalThis can be the WindowProxy of the document before this one while the
// document is created.
//
// For content scripts, it runs in the realm of the extension's wrapper world instead, and builds only the API of
// content scripts.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Content_scripts#webextension_apis
(function (
    send,
    reply,
    setHandler,
    bootstrapJSON,
    globalObject,
    isContentScript,
    publicSuffix,
    views,
    nextMenuItemId,
    controlFilter,
    encodeMessage,
    decodeMessage,
    targetId,
    getMenuTargetElement,
    requestSites,
    currentWindowId,
    compileTabUrlFilter,
    overrideContextMenu
) {
    "use strict";

    const ArrayIsArray = Array.isArray;
    const DateConstructor = Date;
    const DatePrototypeGetTime = Date.prototype.getTime;
    const ArrayPrototypeShift = Array.prototype.shift;
    const ArrayPrototypePush = Array.prototype.push;
    const ArrayPrototypeIncludes = Array.prototype.includes;
    const ArrayPrototypeJoin = Array.prototype.join;
    const ArrayPrototypeSort = Array.prototype.sort;
    const ErrorConstructor = Error;
    const FunctionPrototypeToString = Function.prototype.toString;
    const JSONParse = JSON.parse;
    const JSONStringify = JSON.stringify;
    const MapConstructor = Map;
    const MapPrototypeClear = Map.prototype.clear;
    const MapPrototypeDelete = Map.prototype.delete;
    const MapPrototypeForEach = Map.prototype.forEach;
    const MapPrototypeGet = Map.prototype.get;
    const MapPrototypeGetSize = Object.getOwnPropertyDescriptor(Map.prototype, "size").get;
    const MapPrototypeHas = Map.prototype.has;
    const MapPrototypeSet = Map.prototype.set;
    const WeakMapPrototypeSet = WeakMap.prototype.set;
    const NumberIsFinite = Number.isFinite;
    const NumberIsInteger = Number.isInteger;
    const NumberIsSafeInteger = Number.isSafeInteger;
    const NumberMaxSafeInteger = Number.MAX_SAFE_INTEGER;
    const ObjectCreate = Object.create;
    const ObjectDefineProperty = Object.defineProperty;
    const ObjectEntries = Object.entries;
    const ObjectGetOwnPropertyNames = Object.getOwnPropertyNames;
    const ObjectGetOwnPropertySymbols = Object.getOwnPropertySymbols;
    const ObjectGetOwnPropertyDescriptor = Object.getOwnPropertyDescriptor;
    const ObjectGetPrototypeOf = Object.getPrototypeOf;
    const ObjectHasOwn = Object.hasOwn;
    const ObjectIs = Object.is;
    const ObjectFreeze = Object.freeze;
    const ObjectKeys = Object.keys;
    const ObjectPrototype = Object.prototype;
    const ObjectPrototypeToString = Object.prototype.toString;
    const PromiseConstructor = Promise;
    const PromisePrototypeThen = Promise.prototype.then;
    const RegExpConstructor = RegExp;
    const RegExpPrototypeExec = RegExp.prototype.exec;
    const ReflectApply = Reflect.apply;
    const ReflectDeleteProperty = Reflect.deleteProperty;
    const ReflectSet = Reflect.set;
    const StringConstructor = String;
    const StringPrototypeCharCodeAt = String.prototype.charCodeAt;
    const StringPrototypeSlice = String.prototype.slice;
    const StringPrototypeStartsWith = String.prototype.startsWith;
    const StringPrototypeToLowerCase = String.prototype.toLowerCase;
    const StringPrototypeToUpperCase = String.prototype.toUpperCase;
    const StringPrototypeToWellFormed = String.prototype.toWellFormed;
    const TypeErrorConstructor = TypeError;
    const URLConstructor = URL;
    const WeakSetConstructor = WeakSet;
    const WeakSetPrototypeAdd = WeakSet.prototype.add;
    const WeakSetPrototypeHas = WeakSet.prototype.has;
    const consoleError = console.error;
    const structuredCloneFunction = globalObject.structuredClone;
    const fetchFunction = globalObject.fetch;
    const createImageBitmapFunction = globalObject.createImageBitmap;
    const OffscreenCanvasConstructor = globalObject.OffscreenCanvas;
    const Path2DConstructor = globalObject.Path2D;
    const ImageConstructor = globalObject.Image;
    const HTMLImageElementPrototypeDecode = globalObject.HTMLImageElement?.prototype.decode;
    const NumberPrototypeToString = Number.prototype.toString;
    const MathMax = Math.max;
    const MathRound = Math.round;
    const StringPrototypeIndexOf = String.prototype.indexOf;
    const StringPrototypeLastIndexOf = String.prototype.lastIndexOf;
    const StringPrototypeSplit = String.prototype.split;
    const NumberParseInt = Number.parseInt;
    const reportError = globalObject.reportError;
    const navigatorObject = globalObject.navigator;
    const ArrayBufferPrototypeGetByteLength = ObjectGetOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength").get;
    const Uint8ArrayConstructor = Uint8Array;
    const Uint8ArrayFromBase64 = Uint8Array.fromBase64;
    const TypedArrayPrototypeGetBuffer = ObjectGetOwnPropertyDescriptor(
        ObjectGetPrototypeOf(Uint8Array.prototype),
        "buffer"
    ).get;
    const navigatorLanguagesGetter = ObjectGetOwnPropertyDescriptor(
        ObjectGetPrototypeOf(navigatorObject),
        "languages"
    ).get;

    function call(func, thisValue, ...args) {
        return ReflectApply(func, thisValue, args);
    }

    function report(error) {
        try {
            call(reportError, globalObject, error);
        } catch {}
    }

    const bootstrap = JSONParse(bootstrapJSON);
    // NB: Only a window has the user activation that permissions.request() needs.
    const userActivation = isContentScript ? undefined : globalObject.navigator?.userActivation;
    const userActivationIsActive =
        userActivation === undefined
            ? undefined
            : ObjectGetOwnPropertyDescriptor(ObjectGetPrototypeOf(userActivation), "isActive").get;
    const manifestJSON = JSONStringify(bootstrap.manifest);
    const messages = new MapConstructor(ObjectEntries(bootstrap.messages));

    // Values cross to the Hub as JSON. A value that JSON cannot carry faithfully, such as a function, makes the
    // whole request fail, rather than arriving as something else. As in JSON, a property that is undefined is left
    // out, and an undefined item of an array becomes null.
    function serialize(value, requireFiniteNumbers = false) {
        const json = JSONStringify(value, (key, item) => {
            const type = typeof item;
            if (type === "function" || type === "symbol") throw new TypeErrorConstructor(`A ${type} cannot be sent`);
            if (requireFiniteNumbers && type === "number" && !NumberIsFinite(item))
                throw new TypeErrorConstructor("A non-finite number cannot be sent");
            return item;
        });
        return json === undefined ? "null" : json;
    }

    function serializeMessage(message, contentScriptRequest = false) {
        const encoded = encodeMessage(message, false, contentScriptRequest);
        if (encoded === undefined) throw new ErrorConstructor("The message is too long");
        return JSONStringify(encoded);
    }

    function readMessage(encoded) {
        return encoded === undefined ? undefined : decodeMessage(encoded);
    }

    function request(namespaceName, functionName, args) {
        // JSON turns NaN and infinities into null. For an optional argument like a tab ID that can silently
        // change the target of an operation. Storage and session values, however, are themselves JSON data.
        const setsSessionValue =
            namespaceName === "sessions" && (functionName === "setTabValue" || functionName === "setWindowValue");
        const carriesJSON = call(StringPrototypeStartsWith, namespaceName, "storage.") || setsSessionValue;
        return requestWithJSON(namespaceName, functionName, () => {
            if (setsSessionValue && typeof args[0] === "number" && !NumberIsFinite(args[0]))
                throw new TypeErrorConstructor("A non-finite number cannot be sent");
            return serialize(args, !carriesJSON);
        });
    }

    // Sends a request whose arguments the function serializes, or gives serialized already. The promise rejects with
    // what serializing them throws.
    function requestWithJSON(namespaceName, functionName, argumentsJSON) {
        return new PromiseConstructor((resolve, reject) => {
            const json = typeof argumentsJSON === "function" ? argumentsJSON() : argumentsJSON;
            const site = isContentScript ? new ErrorConstructor() : null;
            send(namespaceName, functionName, json, (error, resultJSON) => {
                if (error !== null) {
                    const reason = new ErrorConstructor(error);
                    if (site) call(WeakMapPrototypeSet, requestSites, reason, site);
                    reject(reason);
                } else resolve(resultJSON === null ? undefined : JSONParse(resultJSON));
            });
        });
    }

    // An event of the API, whose listeners run in the order they were added.
    // NB: The listeners are the keys of a Map, as arrays use built-ins that the page can change, such as their iterator.
    function makeEvent(tellHub = null, wrapListener = null) {
        const listeners = new MapConstructor();
        return {
            restoreSubscription() {
                if (tellHub !== null && call(MapPrototypeGetSize, listeners) > 0) tellHub("addListener");
            },
            // The listeners as they are now, in their order, which listeners that are added or removed later keep.
            snapshot() {
                const snapshot = new MapConstructor();
                call(MapPrototypeForEach, listeners, listener => call(MapPrototypeSet, snapshot, listener, true));
                return snapshot;
            },
            event: {
                addListener(listener, filter = undefined) {
                    if (typeof listener !== "function")
                        throw new TypeErrorConstructor("The listener must be a function");
                    if (call(MapPrototypeHas, listeners, listener)) return;
                    let callback = listener;
                    if (wrapListener !== null) {
                        callback = wrapListener(listener, filter);
                        // Reading the filter may itself have added or removed listeners.
                        if (call(MapPrototypeHas, listeners, listener)) return;
                    }
                    call(MapPrototypeSet, listeners, listener, callback);
                    if (tellHub !== null && call(MapPrototypeGetSize, listeners) === 1) tellHub("addListener");
                },
                removeListener(listener) {
                    if (!call(MapPrototypeDelete, listeners, listener)) return;
                    if (tellHub !== null && call(MapPrototypeGetSize, listeners) === 0) tellHub("removeListener");
                },
                hasListener(listener) {
                    return call(MapPrototypeHas, listeners, listener);
                },
                hasListeners() {
                    return call(MapPrototypeGetSize, listeners) > 0;
                },
            },
        };
    }

    const onMessage = makeEvent();
    const onConnect = makeEvent();
    const onUserScriptMessage = makeEvent();
    const onUserScriptConnect = makeEvent();
    const onInstalled = makeEvent();
    const onStartup = makeEvent();
    const onStorageChanged = makeEvent();
    const onAlarm = makeEvent();
    const onCookieChanged = makeEvent();
    const onDownloadCreated = makeEvent();
    const onDownloadChanged = makeEvent();
    const onDownloadErased = makeEvent();
    const onBookmarkCreated = makeEvent();
    const onBookmarkChanged = makeEvent();
    const onBookmarkMoved = makeEvent();
    const onBookmarkRemoved = makeEvent();
    const onManagementInstalled = makeEvent();
    const onManagementUninstalled = makeEvent();
    const onChromeManagementUninstalled = makeEvent();
    const onManagementEnabled = makeEvent();
    const onManagementDisabled = makeEvent();
    const onHistoryVisited = makeEvent();
    const onHistoryTitleChanged = makeEvent();
    const onSessionsChanged = makeEvent();
    const onHistoryVisitRemoved = makeEvent();
    const onPermissionsAdded = makeEvent();
    const onPermissionsRemoved = makeEvent();
    const onBeforeUserScript = makeEvent();
    // NB: The onChange events of the settings, by "namespace.name", which the chrome and browser namespaces share. Each
    //     is made once, so that building the API again makes none.
    const settingChangeEvents = new MapConstructor();
    // The functions that only throw that a permission is missing, which a permission change replaces.
    const missingPermissionFunctions = new WeakSetConstructor();
    const onCommand = makeEvent();
    const onCommandChanged = makeEvent();
    const onThemeUpdated = makeEvent();
    const onOmniboxInputStarted = makeEvent();
    const onOmniboxInputChanged = makeEvent();
    const onOmniboxInputCancelled = makeEvent();
    const onOmniboxInputEntered = makeEvent();
    const onDeleteSuggestion = makeEvent();
    const onActionClicked = makeEvent();
    const onPageActionClicked = makeEvent();
    const onUserSettingsChanged = makeEvent();
    const onPanelOpened = makeEvent();
    const onPanelClosed = makeEvent();
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/onClicked
    // NB: The browser and chrome namespaces share the menu items that this page made, with their onclick functions.
    const onMenuShown = makeEvent();
    const onMenuHidden = makeEvent();
    const onMenuClicked = makeEvent();
    let menuItemOnclicks = new MapConstructor();
    const onNotificationShown = makeEvent();
    const onNotificationClicked = makeEvent();
    const onNotificationClosed = makeEvent();
    let pendingNotification = null;

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows
    // The Hub sends these events only to the documents that listen to them, by their qualified names.
    const tabsEventNames = [
        "onCreated",
        "onUpdated",
        "onRemoved",
        "onActivated",
        "onZoomChange",
        "onMoved",
        "onAttached",
        "onDetached",
        "onHighlighted",
    ];
    const windowsEventNames = ["onCreated", "onRemoved", "onFocusChanged", "onBoundsChanged"];
    const hubEventNames = [["idle", "onStateChanged"]];
    for (let i = 0; i < tabsEventNames.length; ++i)
        call(ArrayPrototypePush, hubEventNames, ["tabs", tabsEventNames[i]]);
    for (let i = 0; i < windowsEventNames.length; ++i)
        call(ArrayPrototypePush, hubEventNames, ["windows", windowsEventNames[i]]);

    function checkPropertyNames(object, allowed, parameter, method) {
        const keys = ObjectKeys(object);
        const unexpected = [];
        for (let i = 0; i < keys.length; ++i) {
            if (!call(ArrayPrototypeIncludes, allowed, keys[i])) call(ArrayPrototypePush, unexpected, keys[i]);
        }
        if (unexpected.length !== 0) {
            const reason =
                unexpected.length === 1
                    ? `Unexpected property "${unexpected[0]}"`
                    : `Unexpected properties: ${call(ArrayPrototypeJoin, call(ArrayPrototypeSort, unexpected), ", ")}`;
            throw new TypeErrorConstructor(`Type error for parameter ${parameter} (${reason}) for ${method}.`);
        }
        return keys;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onUpdated
    // Keep the filter as it was at registration. A listener receives only the changes it asked for.
    function wrapTabUpdateListener(listener, filter) {
        if (filter == null) return listener;
        if (typeof filter !== "object" || ArrayIsArray(filter))
            throw new TypeErrorConstructor("The filter must be an object");
        checkPropertyNames(
            filter,
            ["tabId", "windowId", "cookieStoreId", "properties", "urls"],
            "filter",
            "tabs.onUpdated"
        );
        const { tabId, windowId, cookieStoreId, properties, urls } = filter;
        if (tabId != null && !NumberIsInteger(tabId)) throw new TypeErrorConstructor("The tab ID is not an integer");
        if (windowId != null && !NumberIsInteger(windowId))
            throw new TypeErrorConstructor("The window ID is not an integer");
        if (cookieStoreId != null && typeof cookieStoreId !== "string")
            throw new TypeErrorConstructor("The cookie store ID is not a string");
        let matchesURL = null;
        if (urls != null) {
            if (!ArrayIsArray(urls) || urls.length === 0)
                throw new TypeErrorConstructor("urls must be a non-empty array");
            matchesURL = compileTabUrlFilter(urls, new URLConstructor(bootstrap.baseURL).hostname);
        }
        let wanted = null;
        if (properties != null) {
            if (!ArrayIsArray(properties) || properties.length === 0)
                throw new TypeErrorConstructor("properties must be a non-empty array");
            wanted = new MapConstructor();
            for (let i = 0; i < properties.length; ++i) {
                const property = properties[i];
                if (!call(ArrayPrototypeIncludes, schemaEnums.tabs.UpdatePropertyName, property))
                    throw new TypeErrorConstructor(`${property} is not a tab update property`);
                call(MapPrototypeSet, wanted, property, true);
            }
        }
        return (id, changes, tab) => {
            if (tabId != null && tabId !== id) return;
            if (windowId != null && (windowId === windowIdCurrent ? currentWindowId() : windowId) !== tab.windowId)
                return;
            if (cookieStoreId != null && cookieStoreId !== tab.cookieStoreId) return;
            if (matchesURL !== null && (tab.url === undefined || !matchesURL(tab.url))) return;
            if (wanted === null) return call(listener, undefined, id, changes, tab);
            const keys = ObjectKeys(changes);
            const filtered = {};
            let matched = false;
            for (let i = 0; i < keys.length; ++i) {
                const key = keys[i];
                if (!call(MapPrototypeHas, wanted, key)) continue;
                filtered[key] = changes[key];
                matched = true;
            }
            if (matched) call(listener, undefined, id, filtered, tab);
        };
    }

    const hubEvents = new MapConstructor();
    for (let i = 0; i < hubEventNames.length; ++i) {
        const namespace = hubEventNames[i][0];
        const eventName = hubEventNames[i][1];
        const tellHub = functionName => {
            // A page can still hold the event object after the Hub stopped monitoring.
            if (namespace === "idle" && !hasPermission("idle")) return;
            call(PromisePrototypeThen, request(namespace, functionName, [eventName]), undefined, error =>
                call(consoleError, console, `${namespace}.${eventName}.${functionName}(): ${errorMessage(error)}`)
            );
        };
        const hubEvent = makeEvent(tellHub, eventName === "onUpdated" ? wrapTabUpdateListener : null);
        call(MapPrototypeSet, hubEvents, `${namespace}.${eventName}`, hubEvent);
    }

    function callListener(listener, argumentsForListener) {
        try {
            ReflectApply(listener, undefined, argumentsForListener());
        } catch (exception) {
            report(exception);
        }
    }

    function callListeners(listeners, argumentsForListener) {
        call(MapPrototypeForEach, listeners, (value, listener) => callListener(listener, argumentsForListener));
    }

    // When the arguments have already been decoded, give the original to the last listener.
    // The item's onclick, if any, is the first listener of a menu click.
    function dispatchClonedEvent(event, args, onclick = undefined) {
        const listeners = event.snapshot();
        const count = call(MapPrototypeGetSize, listeners) + (onclick === undefined ? 0 : 1);
        let remaining = count;
        const next = () => (--remaining === 0 ? args : call(structuredCloneFunction, globalObject, args));
        if (onclick !== undefined) callListener(onclick, next);
        callListeners(listeners, next);
        return count > 0;
    }

    let handlingClick = false;
    function dispatchClick(id, event, args, onclick) {
        const previous = handlingClick;
        handlingClick = true;
        let hasListeners = false;
        try {
            hasListeners = dispatchClonedEvent(event, args, onclick);
        } finally {
            handlingClick = previous;
            if (id !== 0) reply(id, hasListeners, false, null, null);
        }
    }

    function dispatchEvent(event, args) {
        callListeners(event.snapshot(), () => args);
    }

    // Each listener gets its own copy of an event from the Hub. In particular, changing the tab in one
    // tabs.onUpdated listener must not affect the filters of the remaining listeners.
    function dispatchJSONEvent(event, json) {
        callListeners(event.snapshot(), () => JSONParse(json));
    }

    // An event whose listeners the Hub keeps with their filters, each by an ID that this page gives it. The Hub sends
    // the event with the IDs of the listeners that see it, which are found in listenersById. argumentsOf() checks the
    // filter and the options that addListener() takes, and gives the arguments of the request to the Hub for the ID.
    let nextHubListenerId = 1;
    const forgetHubListeners = [];
    function makeHubEvent(namespaceName, eventName, listenersById, argumentsOf, forgetId = null) {
        const ids = new MapConstructor();
        call(ArrayPrototypePush, forgetHubListeners, lostNamespaceName => {
            if (lostNamespaceName !== namespaceName) return;
            call(MapPrototypeForEach, ids, id => {
                call(MapPrototypeDelete, listenersById, id);
                if (forgetId !== null) forgetId(id);
            });
            call(MapPrototypeClear, ids);
        });
        return {
            addListener(listener, filter, options) {
                if (typeof listener !== "function") throw new TypeErrorConstructor("The listener must be a function");
                const argumentsOfId = argumentsOf(filter, options);
                if (call(MapPrototypeHas, ids, listener)) return;
                const id = nextHubListenerId++;
                // NB: The arguments are serialized once, before the listener counts as added, as serializing them runs
                //     code of the extension, which may remove the listener again. argumentsOfId() may give their JSON.
                let argumentsJSON;
                try {
                    const args = argumentsOfId(id);
                    argumentsJSON = typeof args === "string" ? args : serialize(args);
                } catch (error) {
                    if (forgetId !== null) forgetId(id);
                    call(consoleError, console, `${namespaceName}.${eventName}.addListener(): ${errorMessage(error)}`);
                    return;
                }
                if (call(MapPrototypeHas, ids, listener)) {
                    if (forgetId !== null) forgetId(id);
                    return;
                }
                call(MapPrototypeSet, ids, listener, id);
                call(MapPrototypeSet, listenersById, id, listener);
                call(
                    PromisePrototypeThen,
                    requestWithJSON(namespaceName, "addListener", argumentsJSON),
                    undefined,
                    error => {
                        // NB: The listener is not added, unless it was removed and added again since.
                        if (call(MapPrototypeGet, ids, listener) === id) {
                            call(MapPrototypeDelete, ids, listener);
                            call(MapPrototypeDelete, listenersById, id);
                            if (forgetId !== null) forgetId(id);
                        }
                        call(
                            consoleError,
                            console,
                            `${namespaceName}.${eventName}.addListener(): ${errorMessage(error)}`
                        );
                    }
                );
            },
            removeListener(listener) {
                const id = call(MapPrototypeGet, ids, listener);
                if (id === undefined) return;
                call(MapPrototypeDelete, ids, listener);
                call(MapPrototypeDelete, listenersById, id);
                if (forgetId !== null) forgetId(id);
                call(PromisePrototypeThen, request(namespaceName, "removeListener", [id]), undefined, () => {});
            },
            hasListener(listener) {
                return call(MapPrototypeHas, ids, listener);
            },
            hasListeners() {
                return call(MapPrototypeGetSize, ids) > 0;
            },
        };
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest
    // The Hub keeps the filter of each listener, and sends the event of a request with the IDs of the listeners that
    // see it.
    const webRequestListeners = new MapConstructor();
    // The IDs of the asyncBlocking listeners of onAuthRequired, which answer through a callback, as in other browsers.
    const asyncBlockingListenerIds = new MapConstructor();
    const eventsWithBlockingOption = ["onBeforeRequest", "onBeforeSendHeaders", "onHeadersReceived", "onAuthRequired"];

    const webRequestOptions = [
        "blocking",
        "asyncBlocking",
        "requestBody",
        "requestHeaders",
        "responseHeaders",
        "extraHeaders",
    ];

    function checkWebRequestListener(eventName, filter, extraInfoSpec, knownOptions = webRequestOptions) {
        const method = `${eventName}.addListener`;
        const fail = (message, parameter = "filter") => {
            throw new TypeErrorConstructor(`Type error for parameter ${parameter} (${message}) for ${method}.`);
        };
        const invalid = (key, message, parameter) => fail(`Error processing ${key}: ${message}`, parameter);
        const expected = (type, value) => `Expected ${type} instead of ${JSONStringify(value)}`;
        if (
            filter === null ||
            typeof filter !== "object" ||
            ArrayIsArray(filter) ||
            (extraInfoSpec != null && !ArrayIsArray(extraInfoSpec))
        )
            throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);

        const urls = filter.urls;
        if (urls === undefined) fail('Property "urls" is required');
        if (!ArrayIsArray(urls)) invalid("urls", expected("array", urls));
        if (urls.length === 0) invalid("urls", "Array requires at least 1 items; you have 0");
        const checked = { urls: [] };
        for (let i = 0; i < urls.length; ++i) {
            const url = urls[i];
            if (typeof url !== "string") invalid(`urls.${i}`, expected("string", url));
            call(ArrayPrototypePush, checked.urls, url);
        }
        const types = filter.types;
        if (types != null) {
            if (!ArrayIsArray(types)) invalid("types", expected("array", types));
            checked.types = [];
            for (let i = 0; i < types.length; ++i) {
                const type = types[i];
                if (call(ArrayPrototypeIncludes, schemaEnums.webRequest.ResourceType, type))
                    call(ArrayPrototypePush, checked.types, type);
            }
            if (types.length && !checked.types.length) invalid("types", "Array requires at least 1 items; you have 0");
        }
        const ids = ["tabId", "windowId"];
        for (let i = 0; i < ids.length; ++i) {
            const key = ids[i];
            const value = filter[key];
            if (value == null) continue;
            if (!NumberIsInteger(value)) invalid(key, expected("integer", value));
            if (value > NumberMaxSafeInteger || value < -NumberMaxSafeInteger) invalid(key, "Integer is out of range");
            checked[key] = value;
        }
        const incognito = filter.incognito;
        if (incognito != null) {
            if (typeof incognito !== "boolean") invalid("incognito", expected("boolean", incognito));
            checked.incognito = incognito;
        }
        const options = extraInfoSpec == null ? null : [];
        if (options !== null) {
            for (let i = 0; i < extraInfoSpec.length; ++i) {
                const option = extraInfoSpec[i];
                if (typeof option !== "string") invalid(i, expected("string", option), "extraInfoSpec");
                if (!call(ArrayPrototypeIncludes, knownOptions, option))
                    invalid(i, `Invalid enumeration value ${JSONStringify(option)}`, "extraInfoSpec");
                call(ArrayPrototypePush, options, option);
            }
        }
        return { filter: checked, options };
    }

    function makeWebRequestEvent(eventName) {
        const forgetId = id => call(MapPrototypeDelete, asyncBlockingListenerIds, id);
        return makeHubEvent(
            "webRequest",
            eventName,
            webRequestListeners,
            (filter, extraInfoSpec) => {
                const checked = checkWebRequestListener(`webRequest.${eventName}`, filter, extraInfoSpec);
                const options = checked.options;
                // NB: The Hub decides by the permission itself. This throws the error of other browsers at once.
                const isAsyncBlocking =
                    eventName === "onAuthRequired" &&
                    options !== null &&
                    call(ArrayPrototypeIncludes, options, "asyncBlocking");
                if (isAsyncBlocking && call(ArrayPrototypeIncludes, options, "blocking"))
                    throw new ErrorConstructor("The blocking and asyncBlocking options exclude each other");
                if (
                    options !== null &&
                    call(ArrayPrototypeIncludes, eventsWithBlockingOption, eventName) &&
                    (call(ArrayPrototypeIncludes, options, "blocking") || isAsyncBlocking) &&
                    !hasPermission("webRequestBlocking")
                ) {
                    if (eventName !== "onAuthRequired")
                        throw new ErrorConstructor(
                            "Using webRequest.addListener with the blocking option requires the 'webRequestBlocking' permission."
                        );
                    if (!hasPermission("webRequestAuthProvider"))
                        throw new ErrorConstructor(
                            "Using webRequest.onAuthRequired.addListener with the blocking option requires either the " +
                                "'webRequestBlocking' or 'webRequestAuthProvider' permission."
                        );
                }
                return id => {
                    if (isAsyncBlocking) call(MapPrototypeSet, asyncBlockingListenerIds, id, true);
                    return [eventName, id, checked.filter, options];
                };
            },
            forgetId
        );
    }

    const webRequestEventNames = [
        "onBeforeRequest",
        "onBeforeSendHeaders",
        "onSendHeaders",
        "onHeadersReceived",
        "onAuthRequired",
        "onResponseStarted",
        "onBeforeRedirect",
        "onCompleted",
        "onErrorOccurred",
    ];
    const webRequestEvents = {};
    for (let i = 0; i < webRequestEventNames.length; ++i)
        webRequestEvents[webRequestEventNames[i]] = makeWebRequestEvent(webRequestEventNames[i]);

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/proxy
    // The Hub keeps the listeners of proxy.onRequest with those of webRequest, and the request waits for the answer.
    const proxyListeners = new MapConstructor();
    const onProxyRequest = makeHubEvent("proxy", "onRequest", proxyListeners, (filter, extraInfoSpec) => {
        const checked = checkWebRequestListener("proxy.onRequest", filter, extraInfoSpec, ["requestHeaders"]);
        return id => [id, checked.filter, checked.options];
    });
    const onProxyError = makeEvent();
    // Far more than the proxies that a request tries take, and less than what the Hub reads.
    const maxProxyAnswerLength = 1024 * 1024;

    // Answers with the list of what the listeners that have an answer gave. A listener that fails has none, and
    // proxy.onError tells of it, as in other browsers.
    function dispatchProxyRequest(token, ids, details, idsWithHeaders) {
        const answers = new MapConstructor();
        // NB: This is one more than the listeners that are to answer until each was called.
        let pending = 1;
        const settle = () => {
            if (--pending > 0) return;
            let list = "";
            for (let i = 0; i < ids.length; ++i) {
                const answer = call(MapPrototypeGet, answers, i);
                if (answer !== undefined) list += (list === "" ? "" : ",") + answer;
            }
            // NB: The request fails without a response, as the Hub then takes the page for gone.
            reply(token, true, true, list === "" ? null : `[${list}]`, null);
        };
        const fail = error => {
            report(error);
            dispatchEvent(onProxyError, [{ message: errorMessage(error) }]);
        };
        for (let i = 0; i < ids.length; ++i) {
            const listener = call(MapPrototypeGet, proxyListeners, ids[i]);
            if (listener === undefined) continue;
            ++pending;
            const request = detailsForListener(details, i, ids);
            if (!call(ArrayPrototypeIncludes, idsWithHeaders, ids[i])) delete request.requestHeaders;
            // NB: The promise calls the listener, so that one that throws rejects.
            const promise = new PromiseConstructor(resolve => resolve(call(listener, undefined, request)));
            call(
                PromisePrototypeThen,
                promise,
                answer => {
                    try {
                        // NB: The answer comes from the page, whose getters can throw.
                        const json = answer === undefined ? undefined : serialize(answer, true);
                        if (json !== undefined && json.length > maxProxyAnswerLength)
                            throw new ErrorConstructor("The answer is too long");
                        if (json !== undefined) call(MapPrototypeSet, answers, i, json);
                    } catch (exception) {
                        fail(exception);
                    }
                    settle();
                },
                error => {
                    fail(error);
                    settle();
                }
            );
        }
        settle();
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation
    // The Hub keeps the URL filters of each listener, and sends the event of a navigation with the IDs of the listeners
    // that see it.
    const webNavigationEventNames = [
        "onBeforeNavigate",
        "onCommitted",
        "onDOMContentLoaded",
        "onCompleted",
        "onErrorOccurred",
        "onCreatedNavigationTarget",
        "onReferenceFragmentUpdated",
        "onTabReplaced",
        "onHistoryStateUpdated",
    ];
    const webNavigationListeners = new MapConstructor();

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/events/UrlFilter
    // The regular expressions of urlMatches and originAndPathMatches of the URL filters of each listener, by its ID: a
    // pair of them, or null, for each URL filter. They are unanchored, without flags. The Hub names the URL filters
    // whose other conditions match by their index.
    const webNavigationRegExps = new MapConstructor();

    function makeWebNavigationEvent(eventName) {
        return makeHubEvent(
            "webNavigation",
            eventName,
            webNavigationListeners,
            filter => {
                if (filter !== undefined && (filter === null || typeof filter !== "object"))
                    throw new TypeErrorConstructor("The filter must be an object");
                // NB: The URL filters are read once, into plain objects, so that the Hub gets the same patterns that
                //     are compiled here. A regular expression that is not valid fails here, as the Hub cannot tell.
                let urlFilter = null;
                const regExps = [];
                if (filter !== undefined) {
                    urlFilter = ObjectCreate(null);
                    const urls = filter.url;
                    if (ArrayIsArray(urls)) {
                        const entries = [];
                        for (let i = 0; i < urls.length; ++i) {
                            let entry = urls[i];
                            let pair = null;
                            if (entry !== null && typeof entry === "object") {
                                const copy = ObjectCreate(null);
                                const keys = ObjectKeys(entry);
                                for (let k = 0; k < keys.length; ++k) {
                                    // NB: A toJSON() would change what the Hub gets.
                                    if (keys[k] !== "toJSON") copy[keys[k]] = entry[keys[k]];
                                }
                                entry = copy;
                                pair = [
                                    typeof entry.urlMatches === "string"
                                        ? new RegExpConstructor(entry.urlMatches)
                                        : null,
                                    typeof entry.originAndPathMatches === "string"
                                        ? new RegExpConstructor(entry.originAndPathMatches)
                                        : null,
                                ];
                            }
                            call(ArrayPrototypePush, entries, entry);
                            call(ArrayPrototypePush, regExps, pair);
                        }
                        urlFilter.url = entries;
                    } else if (urls !== undefined) {
                        urlFilter.url = urls;
                    }
                }
                // NB: The filter is serialized as it is read, so that the code of the extension that serializing it may
                //     run, such as a toJSON() of a nested value, runs before the listener has an ID. A filter that
                //     cannot be serialized fails as the arguments of other listeners do.
                // NB: What serializing throws may be any value, null and undefined too, so its failure is kept apart.
                let urlFilterJSON = null;
                let serializationFailed = false;
                let serializationError;
                try {
                    urlFilterJSON = serialize(urlFilter);
                } catch (error) {
                    serializationFailed = true;
                    serializationError = error;
                }
                return id => {
                    if (serializationFailed) throw serializationError;
                    call(MapPrototypeSet, webNavigationRegExps, id, regExps);
                    return `[${serialize(eventName)},${id},${urlFilterJSON}]`;
                };
            },
            id => call(MapPrototypeDelete, webNavigationRegExps, id)
        );
    }

    // Whether the regular expressions of one of the URL filters of the listener with the ID, by their indexes, match the
    // URL without its fragment and the URL without its query and fragment.
    function webNavigationRegExpsMatch(id, indexes, strings) {
        const regExps = call(MapPrototypeGet, webNavigationRegExps, id);
        if (regExps === undefined) return false;
        for (let i = 0; i < indexes.length; ++i) {
            // NB: A URL filter that the Hub names must have regular expressions here, or it does not match.
            const pair = regExps[indexes[i]];
            if (pair === undefined || pair === null || (pair[0] === null && pair[1] === null)) continue;
            let matched = true;
            for (let j = 0; j < 2 && matched; ++j) {
                if (pair[j] !== null) matched = call(RegExpPrototypeExec, pair[j], strings[j]) !== null;
            }
            if (matched) return true;
        }
        return false;
    }

    // NB: The browser and chrome namespaces share the events, as they do those of webRequest, so that a listener is
    //     added once whichever namespace adds it.
    const webNavigationEvents = {};
    for (let i = 0; i < webNavigationEventNames.length; ++i)
        webNavigationEvents[webNavigationEventNames[i]] = makeWebNavigationEvent(webNavigationEventNames[i]);

    // The Hub groups webNavigation and webRequest listeners that receive the same details. Each gets
    // an independent copy, including the bytes of a request body. A single listener needs no copy.
    function detailsForListener(details, index, ids) {
        return index + 1 === ids.length ? details : call(structuredCloneFunction, globalObject, details);
    }

    // Calls each listener with the ID, of those that see the event, with its details. The listeners whose URL filters
    // have regular expressions see it if they match one of the strings.
    function dispatchWebNavigationEvent(ids, details, idsWithRegExps, strings) {
        const idsToCall = [];
        for (let i = 0, j = 0; i < ids.length || (idsWithRegExps !== undefined && j < idsWithRegExps.length); ) {
            if (
                idsWithRegExps === undefined ||
                j >= idsWithRegExps.length ||
                (i < ids.length && ids[i] < idsWithRegExps[j][0])
            ) {
                call(ArrayPrototypePush, idsToCall, ids[i++]);
                continue;
            }
            const idAndIndexes = idsWithRegExps[j++];
            try {
                if (webNavigationRegExpsMatch(idAndIndexes[0], idAndIndexes[1], strings))
                    call(ArrayPrototypePush, idsToCall, idAndIndexes[0]);
            } catch (exception) {
                report(exception);
            }
        }
        for (let i = 0; i < idsToCall.length; ++i) {
            const listener = call(MapPrototypeGet, webNavigationListeners, idsToCall[i]);
            if (listener === undefined) continue;
            try {
                call(listener, undefined, detailsForListener(details, i, idsToCall));
            } catch (exception) {
                report(exception);
            }
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/BlockingResponse
    // A blocking listener answers with what to do with the request, or with a promise of it. The first answer that
    // cancels the request decides. Each other part of the answer lists what the listeners gave for it, in their order,
    // and the Hub takes the first that is valid. An event without a token wants no answer.
    const blockingResponseParts = ["redirectUrl", "requestHeaders", "responseHeaders", "authCredentials"];
    // NB: The Hub reads an answer of up to 4 MiB, which this many UTF-16 code units of JSON never exceed. What a listener
    //     gives for a part that does not fit is left out, and the rest of the answer still counts.
    const maxBlockingResponseLength = 1024 * 1024;
    // The Hub refused the data: URL that a listener of this document redirected a request to, for the reason that it
    // names, and the request goes on. The length is that of web_request.rs.
    const maxDataRedirectLength = 512 * 1024;
    function reportRefusedDataRedirect(reason, url, type) {
        let message = `A redirect to a data: URL is not allowed for this ${type} request: ${url}`;
        if (reason === "length")
            message = `A redirect to a data: URL of more than ${maxDataRedirectLength} bytes is not allowed: ${url}`;
        else if (reason === "body") message = `A redirect to a data: URL without a body is not allowed: ${url}`;
        else if (reason === "decode")
            message = `A redirect to a data: URL that cannot be decoded is not allowed: ${url}`;
        report(new ErrorConstructor(message));
    }
    function dispatchWebRequestEvent(token, ids, details) {
        // NB: The bytes of a request body arrive in base64, and listeners read them as an ArrayBuffer.
        const raw = details.requestBody === undefined ? undefined : details.requestBody.raw;
        if (raw !== undefined) {
            for (let i = 0; i < raw.length; ++i)
                raw[i].bytes = call(
                    TypedArrayPrototypeGetBuffer,
                    call(Uint8ArrayFromBase64, Uint8ArrayConstructor, raw[i].bytes)
                );
        }
        // NB: The answers are kept by the position of their listener, in a Map, as arrays use built-ins that the page
        //     can change.
        const results = new MapConstructor();
        let pending = 0;
        let isDispatched = false;
        let isAnswered = false;
        // NB: The JSON is made of strings only, so that nothing of the page runs while it is made.
        const answer = json => {
            if (token === 0 || isAnswered) return;
            isAnswered = true;
            reply(token, true, json !== null, json, null);
        };
        // The answer of each listener, as the JSON of each part that it gives.
        const decide = () => {
            if (!isDispatched || pending > 0) return;
            let json = "";
            for (let n = 0; n < blockingResponseParts.length; ++n) {
                const name = blockingResponseParts[n];
                let list = "";
                for (let i = 0; i < ids.length; ++i) {
                    const parts = call(MapPrototypeGet, results, i);
                    const part = parts === undefined ? undefined : parts[name];
                    if (part === undefined) continue;
                    // NB: Each part needs at most this much more: its name, the brackets, and the separators.
                    if (json.length + list.length + part.length + name.length + 8 > maxBlockingResponseLength) continue;
                    list = `${list}${list === "" ? "" : ","}${part}`;
                }
                if (list !== "") json = `${json}${json === "" ? "{" : ","}"${name}":[${list}]`;
            }
            answer(json === "" ? null : `${json}}`);
        };
        // A cancel decides at once, as nothing that other listeners answer changes it.
        const settle = (i, result) => {
            --pending;
            if (result !== null && typeof result === "object") {
                const parts = ObjectCreate(null);
                // NB: The answer comes from the page, whose getters can throw, and whose values may have no JSON. Only
                //     the part that fails is left out.
                const read = (name, isValid) => {
                    try {
                        const value = result[name];
                        if (value === undefined || !isValid(value)) return;
                        const json = JSONStringify(value);
                        if (typeof json === "string") parts[name] = json;
                    } catch (exception) {
                        report(exception);
                    }
                };
                let cancel = false;
                try {
                    cancel = result.cancel === true;
                } catch (exception) {
                    report(exception);
                }
                if (cancel) {
                    answer(`{"cancel":true}`);
                    return;
                }
                read("redirectUrl", value => typeof value === "string");
                read("requestHeaders", () => true);
                read("responseHeaders", () => true);
                read("authCredentials", () => true);
                call(MapPrototypeSet, results, i, parts);
            }
            decide();
        };
        for (let i = 0; i < ids.length; ++i) {
            const listener = call(MapPrototypeGet, webRequestListeners, ids[i]);
            if (listener === undefined) continue;
            let response;
            try {
                const request = detailsForListener(details, i, ids);
                if (call(MapPrototypeHas, asyncBlockingListenerIds, ids[i])) {
                    // NB: What the listener returns is not its answer, as in other browsers. An exception after the
                    //     listener answered keeps the answer.
                    response = new PromiseConstructor(resolve => {
                        try {
                            call(listener, undefined, request, value => resolve(value));
                        } catch (exception) {
                            report(exception);
                            resolve(undefined);
                        }
                    });
                } else {
                    response = call(listener, undefined, request);
                }
            } catch (exception) {
                report(exception);
                continue;
            }
            ++pending;
            // NB: Resolving with the response reads its "then" in a job, where a getter that throws rejects.
            const promise = new PromiseConstructor(resolve => resolve(response));
            call(
                PromisePrototypeThen,
                promise,
                result => settle(i, result),
                error => {
                    report(error);
                    settle(i, undefined);
                }
            );
        }
        isDispatched = true;
        decide();
    }
    const storageAreaNames = ["local", "sync", "session"];
    const onStorageAreaChanged = new MapConstructor();
    for (let i = 0; i < storageAreaNames.length; ++i)
        call(MapPrototypeSet, onStorageAreaChanged, storageAreaNames[i], makeEvent());

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/onChanged
    function dispatchStorageChange(json) {
        let first = JSONParse(json);
        const areaEvent = call(MapPrototypeGet, onStorageAreaChanged, first[1]);
        // NB: The listeners are those that there are as the dispatch starts.
        const listeners = onStorageChanged.snapshot();
        const areaListeners = areaEvent === undefined ? new MapConstructor() : areaEvent.snapshot();
        // The changes may be large. Reuse the copy we already parsed to find the area.
        const next = () => {
            const args = first ?? JSONParse(json);
            const changes = ObjectEntries(args[0]);
            for (let i = 0; i < changes.length; ++i) {
                const change = changes[i][1];
                if (ObjectHasOwn(change, "oldClone")) {
                    change.oldValue = decodeStorageClone(change.oldClone);
                    delete change.oldClone;
                }
                if (ObjectHasOwn(change, "newClone")) {
                    change.newValue = decodeStorageClone(change.newClone);
                    delete change.newClone;
                }
            }
            first = null;
            return args;
        };
        callListeners(listeners, next);
        callListeners(areaListeners, () => [next()[0]]);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/Port
    // The open ports of the document, by the ID that the Hub gave each. The Hub passes on only what the documents at
    // the ends of a port post on it.
    const ports = new MapConstructor();
    // NB: A port that runtime.connect() opens learns its ID from the Hub, and keeps what it posts until then, but only
    //     so much.
    const maxMessagesBeforePortOpens = 1024;
    // NB: The Hub reads the arguments of a request up to 64 MiB of UTF-8, which hold the ID of the port with the message.
    const maxPortMessageUTF8Length = 64 * 1024 * 1024 - 64;

    // The length in UTF-8 of the JSON text, in which each lone surrogate is escaped.
    function utf8LengthOfJSON(json) {
        let length = 0;
        for (let i = 0; i < json.length; ++i) {
            const codeUnit = call(StringPrototypeCharCodeAt, json, i);
            if (codeUnit < 0x80) length += 1;
            else if (codeUnit < 0x800) length += 2;
            else if (codeUnit >= 0xd800 && codeUnit <= 0xdbff) {
                length += 4;
                ++i;
            } else length += 3;
        }
        return length;
    }

    function checkPortMessageLength(messageJSON) {
        // NB: A message that the Hub would refuse is refused here, as nothing tells the sender otherwise.
        // OPTIMIZATION: Only a message that may be too long is measured.
        if (
            messageJSON.length * 3 > maxPortMessageUTF8Length &&
            utf8LengthOfJSON(messageJSON) > maxPortMessageUTF8Length
        )
            throw new ErrorConstructor("The message is too long");
    }

    // Sends a request whose arguments are JSON already, and whose answer nothing waits for.
    function requestWithoutAnswer(functionName, argumentsJSON) {
        call(PromisePrototypeThen, requestWithJSON("runtime", functionName, argumentsJSON), undefined, () => {});
    }

    function makePort(name, sender) {
        const onPortMessage = makeEvent();
        const onPortDisconnect = makeEvent();
        const state = {
            id: null,
            isOpen: true,
            queuedMessages: new MapConstructor(),
            onMessage: onPortMessage,
            onDisconnect: onPortDisconnect,
        };
        const port = {
            name,
            error: null,
            onMessage: onPortMessage.event,
            onDisconnect: onPortDisconnect.event,
            postMessage(message) {
                if (!state.isOpen) throw new ErrorConstructor("Attempt to postMessage on disconnected port");
                // NB: An application gets the message as plain JSON.
                const messageJSON = state.isNative ? serialize(message) : serializeMessage(message);
                // NB: Serializing the message runs code of the extension, which may have disconnected the port.
                if (!state.isOpen) throw new ErrorConstructor("Attempt to postMessage on disconnected port");
                checkPortMessageLength(messageJSON);
                if (state.id === null) {
                    const count = call(MapPrototypeGetSize, state.queuedMessages);
                    if (count >= maxMessagesBeforePortOpens)
                        throw new ErrorConstructor("Too many messages wait for the port to open");
                    call(MapPrototypeSet, state.queuedMessages, count, messageJSON);
                    return;
                }
                requestWithoutAnswer("postPortMessage", `[${state.id},${messageJSON}]`);
            },
            disconnect() {
                if (!state.isOpen) return;
                state.isOpen = false;
                if (state.id === null) return;
                call(MapPrototypeDelete, ports, state.id);
                requestWithoutAnswer("disconnectPort", `[${state.id}]`);
            },
        };
        if (sender !== undefined) port.sender = sender;
        state.port = port;
        return state;
    }

    // The port learns its ID, and posts what it kept until then, then closes at once if it was closed meanwhile.
    function didOpenPort(state, id) {
        state.id = id;
        call(MapPrototypeForEach, state.queuedMessages, messageJSON =>
            requestWithoutAnswer("postPortMessage", `[${id},${messageJSON}]`)
        );
        state.queuedMessages = new MapConstructor();
        if (!state.isOpen) {
            requestWithoutAnswer("disconnectPort", `[${id}]`);
            return;
        }
        call(MapPrototypeSet, ports, id, state);
    }

    function didClosePort(state, error) {
        // NB: A port that never opened keeps nothing that it was to post.
        state.queuedMessages = new MapConstructor();
        if (!state.isOpen) return;
        state.isOpen = false;
        if (error !== null) state.port.error = ObjectFreeze({ message: error });
        // NB: A port of the chrome namespace tells its listeners of the error with runtime.lastError.
        if (error !== null && state.setsLastError) {
            const lastErrorValue = { message: error };
            call(MapPrototypeForEach, state.onDisconnect.snapshot(), (value, listener) =>
                callWithLastError(listener, lastErrorValue, [state.port])
            );
            return;
        }
        dispatchEvent(state.onDisconnect, [state.port]);
    }

    // https://developer.chrome.com/docs/extensions/reference/api/runtime#method-connectNative
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/connectNative
    // The Hub starts the native application and gives the port its ID. If it cannot, the port closes with the error
    // that each namespace gives.
    // INTEROP: The browser namespace refuses a name that is not words between dots at once, and names the application in
    //          its error.
    function isWordsBetweenDots(name) {
        if (name.length === 0) return false;
        let previousWasDot = true;
        for (let i = 0; i < name.length; ++i) {
            const codeUnit = call(StringPrototypeCharCodeAt, name, i);
            if (codeUnit === 0x2e) {
                if (previousWasDot) return false;
                previousWasDot = true;
                continue;
            }
            const isWordCharacter =
                (codeUnit >= 0x30 && codeUnit <= 0x39) ||
                (codeUnit >= 0x41 && codeUnit <= 0x5a) ||
                (codeUnit >= 0x61 && codeUnit <= 0x7a) ||
                codeUnit === 0x5f;
            if (!isWordCharacter) return false;
            previousWasDot = false;
        }
        return !previousWasDot;
    }
    function checkNativeApplicationName(name, functionName, isChrome) {
        if (isChrome) {
            if (typeof name !== "string") throw new TypeErrorConstructor("The name of the application is not a string");
            return;
        }
        if (typeof name !== "string" || !isWordsBetweenDots(name))
            throw new ErrorConstructor(
                `Type error for parameter application (String "${name}" must match /^\\w+(\\.\\w+)*$/) for runtime.${functionName}.`
            );
    }

    // https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging#native-messaging-debugging
    const nativeApplicationExitError = "Native host has exited.";

    // The error of an application that is not there, or that the extension may not start.
    function noNativeApplicationError(name, isChrome) {
        return isChrome ? "Specified native messaging host not found." : `No such native application ${name}`;
    }

    function connectNative(name, isChrome) {
        checkNativeApplicationName(name, "connectNative", isChrome);
        const state = makePort(name, undefined);
        state.setsLastError = isChrome;
        state.isNative = true;
        // INTEROP: A port of the chrome namespace has an error once its native application exits, and one of the browser
        //          namespace has none.
        if (isChrome) state.exitError = nativeApplicationExitError;
        call(
            PromisePrototypeThen,
            request("runtime", "connectNative", [name]),
            id => {
                if (id === null) didClosePort(state, noNativeApplicationError(name, isChrome));
                else didOpenPort(state, id);
            },
            error => didClosePort(state, errorMessage(error))
        );
        return state.port;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendNativeMessage
    // Starts the native application for the message alone, over a port that the extension never sees, and resolves
    // with the first message that the application sends back.
    function sendNativeMessage(args, isChrome) {
        const name = args[0];
        checkNativeApplicationName(name, "sendNativeMessage", isChrome);
        const messageJSON = serialize(args[1]);
        checkPortMessageLength(messageJSON);
        const state = makePort(name, undefined);
        state.isNative = true;
        return new PromiseConstructor((resolve, reject) => {
            // An application may send a message before it has the one of the call, which the Hub may yet refuse.
            let isPosted = false;
            let hasResponse = false;
            let response;
            const resolveOncePostedAndAnswered = () => {
                if (!isPosted || !hasResponse) return;
                resolve(response);
                state.port.disconnect();
            };
            state.onMessage.event.addListener(message => {
                if (hasResponse) return;
                hasResponse = true;
                response = message;
                resolveOncePostedAndAnswered();
            });
            state.onDisconnect.event.addListener(port =>
                reject(new ErrorConstructor(port.error === null ? nativeApplicationExitError : port.error.message))
            );
            call(
                PromisePrototypeThen,
                request("runtime", "connectNative", [name]),
                id => {
                    if (id === null) {
                        reject(new ErrorConstructor(noNativeApplicationError(name, isChrome)));
                        return;
                    }
                    didOpenPort(state, id);
                    // The Hub refuses some JSON that a page makes, and an application answers no message that it does
                    // not get.
                    call(
                        PromisePrototypeThen,
                        requestWithJSON("runtime", "postPortMessage", `[${id},${messageJSON}]`),
                        () => {
                            isPosted = true;
                            resolveOncePostedAndAnswered();
                        },
                        error => {
                            reject(new ErrorConstructor(errorMessage(error)));
                            state.port.disconnect();
                        }
                    );
                },
                error => reject(new ErrorConstructor(errorMessage(error)))
            );
        });
    }

    function messageOptionKeys(value) {
        if (value === undefined || value === null) return [];
        if (typeof value !== "object" || ArrayIsArray(value)) return null;
        return ObjectKeys(value);
    }

    function normalizeConnectInfo(namespaceName, info) {
        if (info != null && !isPlainObject(info))
            throw new ErrorConstructor(`Incorrect argument types for ${namespaceName}.connect.`);
        const keys = info == null ? [] : ObjectKeys(info);

        const invalid = reason =>
            new ErrorConstructor(`Type error for parameter connectInfo (${reason}) for ${namespaceName}.connect.`);
        const options = ObjectCreate(null);
        for (let i = 0; i < keys.length; ++i) {
            const key = keys[i];
            let type;
            if (key === "name" || (namespaceName === "tabs" && key === "documentId")) type = "string";
            else if (namespaceName === "tabs" && key === "frameId") type = "integer";
            else if (namespaceName === "runtime" && key === "includeTlsChannelId") type = "boolean";
            else throw invalid(`Unexpected property "${key}"`);

            const value = info[key];
            if (value === undefined || value === null) continue;
            if (type === "integer" ? !NumberIsInteger(value) : typeof value !== type)
                throw invalid(`Error processing ${key}: Expected ${type} instead of ${JSONStringify(value)}`);
            if (key === "frameId" && value < 0)
                throw invalid(`Error processing frameId: Integer ${value} is too small (must be at least 0)`);
            if (key !== "includeTlsChannelId") options[key] = value;
        }
        return options;
    }

    function connect(namespaceName, target, info, setsLastError) {
        const options = normalizeConnectInfo(namespaceName, info);
        const state = makePort(options.name ?? "", undefined);
        state.setsLastError = setsLastError;
        const promise = request(namespaceName, "connect", [target, options]);
        call(
            PromisePrototypeThen,
            promise,
            id => didOpenPort(state, id),
            error => didClosePort(state, errorMessage(error))
        );
        return state.port;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/connect
    // The arguments are ([extensionId,] [connectInfo]).
    function connectToExtension(args, setsLastError) {
        const first = args[0];
        if (args.length === 1 && typeof first !== "string") return connect("runtime", null, first, setsLastError);
        if (args.length > 2 || (first !== undefined && first !== null && typeof first !== "string"))
            throw new ErrorConstructor("Incorrect argument types for runtime.connect.");
        return connect("runtime", first || null, args[1], setsLastError);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/connect
    function connectToTab(args, setsLastError) {
        if (args.length > 2 || !NumberIsInteger(args[0]) || args[0] < 0)
            throw new ErrorConstructor("Incorrect argument types for tabs.connect.");
        return connect("tabs", args[0], args[1], setsLastError);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onConnect
    // NB: The document tells the Hub whether it has listeners, as the opener learns that nothing listens.
    function dispatchConnect(event, token, id, name, sender) {
        if (call(MapPrototypeGetSize, event.snapshot()) === 0) {
            reply(token, false, false, null, null);
            return;
        }
        const state = makePort(name, sender);
        state.id = id;
        call(MapPrototypeSet, ports, id, state);
        reply(token, true, false, null, null);
        dispatchEvent(event, [state.port]);
    }

    // NB: The error may come from the page, whose getters can throw.
    function errorMessage(error) {
        try {
            if (error !== null && typeof error === "object") {
                const message = error.message;
                if (typeof message === "string") return message;
            }
        } catch {}
        return "An unexpected error occurred";
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onMessage
    // The first listener that answers decides the answer: with sendResponse(), with a promise that it returns, or with
    // a later sendResponse() after it returned true.
    function dispatchMessage(event, token, message, sender) {
        const listeners = event.snapshot();
        let isAnswered = false;
        const answer = (responseJSON, error) => {
            if (isAnswered) return;
            isAnswered = true;
            try {
                reply(token, true, true, responseJSON, error);
            } catch (exception) {
                // NB: The native function refuses a response that is too long, which the sender learns as an error.
                reply(token, true, true, null, errorMessage(exception));
            }
        };
        const sendResponse = response => {
            if (isAnswered) return;
            let responseJSON;
            try {
                responseJSON = JSONStringify(encodeMessage(response, true));
            } catch {
                if (!isAnswered) {
                    isAnswered = true;
                    reply(token, false, false, null, null);
                }
                return;
            }
            if (responseJSON === undefined) answer(null, "The response is too long");
            else answer(responseJSON, null);
        };
        let willAnswer = false;
        call(MapPrototypeForEach, listeners, (value, listener) => {
            // Only a listener that returns true keeps its own sendResponse callback after it returns.
            let canRespond = true;
            const respond = response => {
                if (canRespond) sendResponse(response);
            };
            let result;
            try {
                result = call(listener, undefined, message, sender, respond);
            } catch (exception) {
                if (!isAnswered) answer(null, errorMessage(exception));
                report(exception);
                return;
            } finally {
                canRespond = result === true;
            }
            let then;
            try {
                if (result !== null && typeof result === "object") then = result.then;
            } catch (exception) {
                report(exception);
                return;
            }
            if (result === true) {
                willAnswer = true;
            } else if (typeof then === "function") {
                willAnswer = true;
                // Use the method we already read. Resolving with result itself would run a getter twice.
                const promise = new PromiseConstructor(resolve =>
                    resolve({ then: (fulfill, reject) => call(then, result, fulfill, reject) })
                );
                call(PromisePrototypeThen, promise, sendResponse, error => answer(null, errorMessage(error)));
            }
        });
        if (!willAnswer && !isAnswered) {
            isAnswered = true;
            reply(token, call(MapPrototypeGetSize, listeners) > 0, false, null, null);
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/StreamFilter
    // The filters of webRequest.filterResponseData() of this document, by the ID that it gives each, until they end.
    // The Hub checks each command, so a filter that the extension changed only breaks itself.
    const responseFilters = new MapConstructor();
    let lastResponseFilterId = 0;
    // The commands of controlFilter(), see Bindings/Rust/src/web_extensions/extension_api.rs.
    const filterAttach = 0;
    const filterWrite = 1;
    const filterAcknowledge = 2;
    const filterClose = 3;
    const filterDisconnect = 4;

    const filterEventTypes = ["data", "start", "stop", "error"];

    // NB: The listeners of addEventListener() run after the on* handler, as for an EventTarget.
    function dispatchFilterEvent(state, handlerName, event) {
        const responseFilter = state.filter;
        let handler = null;
        try {
            handler = responseFilter[handlerName];
        } catch (exception) {
            report(exception);
        }
        const listeners = state.listeners[event.type];
        const callbacks = typeof handler === "function" ? [handler] : [];
        for (let i = 0; i < listeners.length; ++i) call(ArrayPrototypePush, callbacks, listeners[i]);
        for (let i = 0; i < callbacks.length; ++i) {
            const callback = callbacks[i];
            try {
                if (typeof callback === "function") call(callback, responseFilter, event);
                else call(callback.handleEvent, callback, event);
            } catch (exception) {
                report(exception);
            }
        }
    }

    function startFilter(state) {
        if (state.status !== "uninitialized") return;
        state.status = "transferringdata";
        dispatchFilterEvent(state, "onstart", { type: "start" });
    }

    // NB: Each chunk is acknowledged as it is given to ondata, so what the Hub was not told of is what ondata was not
    //     given, which goes on unchanged if the filter goes away. The Hub sends more once it learns of it, which a
    //     suspended filter does once it resumes.
    function deliverFilterData(state, data) {
        controlFilter(filterAcknowledge, state.id, call(ArrayBufferPrototypeGetByteLength, data));
        dispatchFilterEvent(state, "ondata", { type: "data", data });
    }

    function deliverFilterEnd(state) {
        state.status = "finishedtransferringdata";
        dispatchFilterEvent(state, "onstop", { type: "stop" });
    }

    function didReceiveFilterData(state, data) {
        startFilter(state);
        if (state.status === "suspended") {
            call(ArrayPrototypePush, state.held, data);
            return;
        }
        if (state.status === "transferringdata") deliverFilterData(state, data);
    }

    function didReceiveFilterEnd(state, error) {
        if (error !== null) {
            call(MapPrototypeDelete, responseFilters, state.id);
            state.held = [];
            state.status = "failed";
            state.error = error;
            dispatchFilterEvent(state, "onerror", { type: "error" });
            return;
        }
        startFilter(state);
        if (state.status === "suspended") {
            state.heldEnd = true;
            return;
        }
        if (state.status === "transferringdata") deliverFilterEnd(state);
    }

    function canTransfer(state) {
        return (
            state.status === "transferringdata" ||
            state.status === "finishedtransferringdata" ||
            state.status === "suspended"
        );
    }

    function throwFilterState(state) {
        throw new ErrorConstructor(`The filter is ${state.status}`);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/filterResponseData
    function filterResponseData(requestId) {
        const id = ++lastResponseFilterId;
        const state = {
            id,
            status: "uninitialized",
            error: "",
            held: [],
            heldEnd: false,
            filter: null,
            listeners: { data: [], start: [], stop: [], error: [] },
        };
        const responseFilter = {
            ondata: null,
            onstart: null,
            onstop: null,
            onerror: null,
            get status() {
                return state.status;
            },
            get error() {
                return state.error;
            },
            addEventListener(type, callback) {
                if (
                    !call(ArrayPrototypeIncludes, filterEventTypes, type) ||
                    callback === null ||
                    callback === undefined
                )
                    return;
                const listeners = state.listeners[type];
                if (!call(ArrayPrototypeIncludes, listeners, callback)) call(ArrayPrototypePush, listeners, callback);
            },
            removeEventListener(type, callback) {
                if (!call(ArrayPrototypeIncludes, filterEventTypes, type)) return;
                const listeners = state.listeners[type];
                const kept = [];
                for (let i = 0; i < listeners.length; ++i) {
                    if (listeners[i] !== callback) call(ArrayPrototypePush, kept, listeners[i]);
                }
                state.listeners[type] = kept;
            },
            write(data) {
                if (!canTransfer(state)) throwFilterState(state);
                controlFilter(filterWrite, id, data);
            },
            close() {
                if (!canTransfer(state)) throwFilterState(state);
                state.held = [];
                call(MapPrototypeDelete, responseFilters, id);
                state.status = "closed";
                controlFilter(filterClose, id, 0);
            },
            disconnect() {
                if (state.status === "disconnected") return;
                if (!canTransfer(state)) throwFilterState(state);
                // NB: As in other browsers, what ondata was not given, such as what a suspended filter held, goes on
                //     unchanged, which the Hub passes on.
                state.held = [];
                call(MapPrototypeDelete, responseFilters, id);
                state.status = "disconnected";
                controlFilter(filterDisconnect, id, 0);
            },
            suspend() {
                if (state.status === "suspended") return;
                if (state.status !== "transferringdata") throwFilterState(state);
                state.status = "suspended";
            },
            resume() {
                if (state.status === "transferringdata") return;
                if (state.status !== "suspended") throwFilterState(state);
                state.status = "transferringdata";
                while (state.held.length > 0 && state.status === "transferringdata")
                    deliverFilterData(state, call(ArrayPrototypeShift, state.held));
                if (state.heldEnd && state.status === "transferringdata") {
                    state.heldEnd = false;
                    deliverFilterEnd(state);
                }
            },
        };
        state.filter = responseFilter;
        call(MapPrototypeSet, responseFilters, id, state);
        // NB: The Hub refuses an ID that names no request, as it refuses any request that the filter may not attach to.
        const text = StringConstructor(requestId);
        const number = NumberParseInt(text, 10);
        const isRequestId =
            NumberIsInteger(number) &&
            number > 0 &&
            number <= NumberMaxSafeInteger &&
            StringConstructor(number) === text;
        controlFilter(filterAttach, id, isRequestId ? number : 0);
        return responseFilter;
    }

    // NB: For a user script that is about to run, the handler gets its metadata as JSON, then the handle of its global
    //     and the functions defineGlobals() and export() for it.
    setHandler((kind, id, text, json, userScriptGlobal, defineGlobals, exportToUserScript) => {
        if (kind === "userScript") {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/UserScript
            dispatchEvent(onBeforeUserScript, [
                {
                    metadata: text === "" ? undefined : JSONParse(text),
                    global: userScriptGlobal,
                    defineGlobals,
                    export: exportToUserScript,
                },
            ]);
            return;
        }
        if (kind === "filterData" || kind === "filterEnd") {
            const state = call(MapPrototypeGet, responseFilters, id);
            if (state === undefined) return;
            if (kind === "filterData") didReceiveFilterData(state, json);
            else didReceiveFilterEnd(state, text);
            return;
        }
        if (kind !== "event") return;
        if (text === "webRequest.dataRedirectRefused") {
            const refusal = JSONParse(json);
            reportRefusedDataRedirect(refusal[0], refusal[1], refusal[2]);
            return;
        }
        if (text === "webRequest.onProxyRequest") {
            const idsAndDetails = JSONParse(json);
            dispatchProxyRequest(id, idsAndDetails[0], idsAndDetails[1], idsAndDetails[2]);
            return;
        }
        if (text === "proxy.onError") {
            dispatchJSONEvent(onProxyError, json);
            return;
        }
        if (call(StringPrototypeStartsWith, text, "webRequest.")) {
            const idsAndDetails = JSONParse(json);
            dispatchWebRequestEvent(id, idsAndDetails[0], idsAndDetails[1]);
            return;
        }
        if (call(StringPrototypeStartsWith, text, "webNavigation.")) {
            // NB: An event with a token holds the parser start of the page until the listeners returned. The calls that
            //     they made went to the Hub before this answer, which nothing that throws may keep from being sent.
            try {
                const idsAndDetails = JSONParse(json);
                dispatchWebNavigationEvent(idsAndDetails[0], idsAndDetails[1], idsAndDetails[2], idsAndDetails[3]);
            } finally {
                if (id !== 0) reply(id, true, false, null, null);
            }
            return;
        }
        if (text === "runtime.onConnect" || text === "runtime.onUserScriptConnect") {
            const portAndSender = JSONParse(json);
            dispatchConnect(
                text === "runtime.onConnect" ? onConnect : onUserScriptConnect,
                id,
                portAndSender[0],
                portAndSender[1],
                portAndSender[2]
            );
            return;
        }
        if (text === "runtime.onPortMessage") {
            const portAndMessage = JSONParse(json);
            const state = call(MapPrototypeGet, ports, portAndMessage[0]);
            if (state === undefined || !state.isOpen) return;
            let message;
            try {
                message = state.isNative ? portAndMessage[1] : readMessage(portAndMessage[1]);
            } catch {
                return;
            }
            dispatchEvent(state.onMessage, [message, state.port]);
            return;
        }
        if (text === "runtime.onPortDisconnect") {
            const portAndError = JSONParse(json);
            const state = call(MapPrototypeGet, ports, portAndError[0]);
            if (state === undefined) return;
            call(MapPrototypeDelete, ports, portAndError[0]);
            const hasExitError = portAndError[1] === null && state.exitError !== undefined;
            didClosePort(state, hasExitError ? state.exitError : portAndError[1]);
            return;
        }
        if (text === "runtime.onInstalled") {
            dispatchJSONEvent(onInstalled, json);
            return;
        }
        if (text === "runtime.onStartup") {
            dispatchEvent(onStartup, []);
            return;
        }
        if (text === "omnibox.onInputStarted" || text === "omnibox.onInputCancelled") {
            dispatchJSONEvent(
                text === "omnibox.onInputStarted" ? onOmniboxInputStarted : onOmniboxInputCancelled,
                json
            );
            return;
        }
        if (text === "omnibox.onInputChanged") {
            const change = JSONParse(json);
            callListeners(onOmniboxInputChanged.snapshot(), () => [change[0], items => suggest(change[1], items)]);
            return;
        }
        if (text === "omnibox.onDeleteSuggestion") {
            dispatchJSONEvent(onDeleteSuggestion, json);
            return;
        }
        if (text === "omnibox.onInputEntered") {
            dispatchClick(id, onOmniboxInputEntered, JSONParse(json));
            return;
        }
        if (text === "commands.onCommand") {
            dispatchClick(id, onCommand, JSONParse(json));
            return;
        }
        if (text === "theme.onUpdated") {
            dispatchJSONEvent(onThemeUpdated, json);
            return;
        }
        if (text === "commands.onChanged") {
            dispatchJSONEvent(onCommandChanged, json);
            return;
        }
        if (text === "action.onUserSettingsChanged") {
            dispatchJSONEvent(onUserSettingsChanged, json);
            return;
        }
        if (bootstrap.pageAction && text === "pageAction.onClicked") {
            dispatchClick(id, onPageActionClicked, JSONParse(json));
            return;
        }
        if (bootstrap.action !== null && text === `${bootstrap.action}.onClicked`) {
            // NB: The Hub asks whether a page listens, to note a click that nothing hears.
            dispatchClick(id, onActionClicked, JSONParse(json));
            return;
        }
        if (text === "sidePanel.onOpened" || text === "sidePanel.onClosed") {
            dispatchJSONEvent(text === "sidePanel.onOpened" ? onPanelOpened : onPanelClosed, json);
            return;
        }
        if (text === "menus.onShown") {
            dispatchJSONEvent(onMenuShown, json);
            return;
        }
        if (text === "menus.onHidden") {
            dispatchEvent(onMenuHidden, []);
            return;
        }
        if (text === "menus.onClicked") {
            const parsed = JSONParse(json);
            const args = [parsed[0], parsed[1] ?? undefined];
            // NB: The Hub tells which page gave the onclick that stays, as each page keeps the onclicks it gave.
            const onclick =
                parsed[2] === true ? call(MapPrototypeGet, menuItemOnclicks, parsed[0].menuItemId) : undefined;
            dispatchClick(id, onMenuClicked, args, onclick);
            return;
        }
        if (text === "bookmarks.onCreated") {
            dispatchJSONEvent(onBookmarkCreated, json);
            return;
        }
        if (text === "bookmarks.onChanged") {
            dispatchJSONEvent(onBookmarkChanged, json);
            return;
        }
        if (text === "bookmarks.onMoved") {
            dispatchJSONEvent(onBookmarkMoved, json);
            return;
        }
        if (text === "bookmarks.onRemoved") {
            dispatchJSONEvent(onBookmarkRemoved, json);
            return;
        }
        if (text === "management.onInstalled") {
            dispatchJSONEvent(onManagementInstalled, json);
            return;
        }
        if (text === "management.onUninstalled") {
            // Chrome passes just the ID. Snapshot both sets of listeners before calling either.
            const chromeListeners = onChromeManagementUninstalled.snapshot();
            dispatchJSONEvent(onManagementUninstalled, json);
            if (call(MapPrototypeGetSize, chromeListeners)) {
                const id = JSONParse(json)[0].id;
                callListeners(chromeListeners, () => [id]);
            }
            return;
        }
        if (text === "management.onEnabled") {
            dispatchJSONEvent(onManagementEnabled, json);
            return;
        }
        if (text === "management.onDisabled") {
            dispatchJSONEvent(onManagementDisabled, json);
            return;
        }
        if (text === "history.onVisited") {
            dispatchJSONEvent(onHistoryVisited, json);
            return;
        }
        if (text === "history.onTitleChanged") {
            dispatchJSONEvent(onHistoryTitleChanged, json);
            return;
        }
        if (text === "history.onVisitRemoved") {
            dispatchJSONEvent(onHistoryVisitRemoved, json);
            return;
        }
        if (text === "downloads.onCreated") {
            callListeners(onDownloadCreated.snapshot(), () => withDownloadDetails(JSONParse(json)));
            return;
        }
        if (text === "downloads.onChanged") {
            dispatchJSONEvent(onDownloadChanged, json);
            return;
        }
        if (text === "downloads.onErased") {
            dispatchJSONEvent(onDownloadErased, json);
            return;
        }
        if (text === "sessions.onChanged") {
            dispatchEvent(onSessionsChanged, []);
            return;
        }
        if (text === "cookies.onChanged") {
            dispatchJSONEvent(onCookieChanged, json);
            return;
        }
        if (text === "settings.onChange") {
            const parsed = JSONParse(json);
            const settingEvent = call(MapPrototypeGet, settingChangeEvents, parsed[0] + "." + parsed[1]);
            if (settingEvent !== undefined) dispatchClonedEvent(settingEvent, [parsed[2]]);
            return;
        }
        if (text === "notifications.onShown") {
            dispatchJSONEvent(onNotificationShown, json);
            return;
        }
        if (text === "notifications.onClicked") {
            dispatchJSONEvent(onNotificationClicked, json);
            return;
        }
        if (text === "notifications.onClosed") {
            dispatchJSONEvent(onNotificationClosed, json);
            return;
        }
        if (text === "alarms.onAlarm") {
            dispatchJSONEvent(onAlarm, json);
            return;
        }
        if (text === "permissions.onAdded" || text === "permissions.onRemoved") {
            // NB: The Hub sends the change with what the API of a page that is made now is built from.
            const changeAndBootstrap = JSONParse(json);
            try {
                permissionsDidChange(changeAndBootstrap[1]);
            } finally {
                dispatchClonedEvent(text === "permissions.onAdded" ? onPermissionsAdded : onPermissionsRemoved, [
                    changeAndBootstrap[0],
                ]);
            }
            return;
        }
        if (text === "storage.onChanged") {
            dispatchStorageChange(json);
            return;
        }
        const hubEvent = call(MapPrototypeGet, hubEvents, text);
        if (hubEvent !== undefined) {
            dispatchJSONEvent(hubEvent, json);
            return;
        }
        if (text !== "runtime.onMessage" && text !== "runtime.onUserScriptMessage") {
            reply(id, false, false, null, null);
            return;
        }
        const messageAndSender = JSONParse(json);
        let message;
        try {
            message = readMessage(messageAndSender[0]);
        } catch {
            reply(id, false, false, null, null);
            return;
        }
        dispatchMessage(
            text === "runtime.onMessage" ? onMessage : onUserScriptMessage,
            id,
            message,
            messageAndSender[1]
        );
    });

    let lastError = null;
    let lastErrorWasChecked = false;

    function callWithLastError(callback, error, args, exposeError = false) {
        lastError = error === null || exposeError ? error : ObjectFreeze({ message: error.message });
        lastErrorWasChecked = false;
        try {
            ReflectApply(callback, undefined, args);
        } catch (exception) {
            report(exception);
        } finally {
            if (lastError !== null && !lastErrorWasChecked)
                call(consoleError, console, `Unchecked runtime.lastError: ${lastError.message}`);
            lastError = null;
        }
    }

    const takesCallbacks = true;
    function promiseFunction(takesCallback, makePromise, exposeError = false) {
        return function (...args) {
            let callback = null;
            if (args.length > 0 && typeof args[args.length - 1] === "function") {
                if (!takesCallback) throw new TypeErrorConstructor("This function does not take a callback");
                callback = args[args.length - 1];
                args.length -= 1;
            }
            const promise = makePromise(args);
            if (callback === null) return promise;
            call(
                PromisePrototypeThen,
                promise,
                result => callWithLastError(callback, null, [result]),
                error => callWithLastError(callback, error, [], exposeError)
            );
        };
    }

    // Makes the functions of the namespace that the Hub runs, which send the first of their arguments unless
    // normalizeArguments makes others of them.
    function hubFunctions(namespaceName, sendRequest = request) {
        return (functionName, normalizeArguments = firstArgument, normalizeResult = null, takesCallback = true) =>
            promiseFunction(takesCallback, args => {
                const promise = sendRequest(namespaceName, functionName, normalizeArguments(args));
                return normalizeResult === null ? promise : call(PromisePrototypeThen, promise, normalizeResult);
            });
    }

    // runtime.sendMessage() and tabs.sendMessage(), whose message and answer cross as serializeMessage() makes them.
    function messageFunction(namespaceName, takesCallback, normalizeArguments) {
        return promiseFunction(
            takesCallback,
            args => {
                const normalized = normalizeArguments(args);
                const promise = requestWithJSON(namespaceName, "sendMessage", () => {
                    if (typeof normalized[1] === "symbol") throw new ErrorConstructor("An unexpected error occurred");
                    let message;
                    try {
                        message = serializeMessage(normalized[1], isContentScript);
                    } catch (error) {
                        const isObject = error !== null && typeof error === "object";
                        if (isObject && (isContentScript || getBackgroundPage() === globalObject.window)) throw error;
                        throw new ErrorConstructor(errorMessage(error));
                    }
                    return `[${serialize(normalized[0])},${message},${serialize(normalized[2], true)}]`;
                });
                return call(PromisePrototypeThen, promise, readMessage);
            },
            true
        );
    }

    // A function of a stub, which does nothing in the Hub: its promise settles at once with what the implementation
    // returns for the arguments, or rejects with what it throws.
    function stubFunction(takesCallback, implementation) {
        return promiseFunction(takesCallback, args => new PromiseConstructor(resolve => resolve(implementation(args))));
    }

    // A synchronous getter has no callback slot. The asynchronous version accepts a callback
    // or an explicit null or undefined in its place.
    function synchronousGetter(method, read) {
        return function () {
            if (arguments.length !== 0) throw new TypeErrorConstructor(`${method}() takes no arguments`);
            return read();
        };
    }

    function asynchronousGetter(method, read) {
        return stubFunction(takesCallbacks, atMostArguments(method, 0, read));
    }

    // A function of a feature that the browser does not have, which rejects to say so.
    function notSupported(takesCallback, name) {
        return stubFunction(takesCallback, () => {
            throw new ErrorConstructor(`${name}() is not supported`);
        });
    }

    // Whether the value can be the options of runtime.sendMessage(): null, undefined, or an object with no other
    // properties than the options.
    function isSendMessageOptions(value) {
        const keys = messageOptionKeys(value);
        if (keys === null) return false;
        if (keys.length === 0) return true;
        if (keys.length !== 1 || keys[0] !== "includeTlsChannelId") return false;
        const includeTlsChannelId = value.includeTlsChannelId;
        return (
            includeTlsChannelId === undefined ||
            includeTlsChannelId === null ||
            typeof includeTlsChannelId === "boolean"
        );
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendMessage
    // The arguments are ([extensionId,] message [, options]).
    // INTEROP: Of two arguments, the second is the options if it can be, and the first is then the message, as sending
    //          a message to the extension itself is more common than sending options to another one.
    function normalizeSendMessageArguments(args) {
        if (args.length === 1) return [null, args[0], null];
        if (args.length === 2 && isSendMessageOptions(args[1])) return [null, args[0], null];
        if (args.length !== 2 && args.length !== 3)
            throw new TypeErrorConstructor("runtime.sendMessage() takes one to three arguments");
        const target = args[0];
        if (target !== undefined && target !== null && typeof target !== "string")
            throw new TypeErrorConstructor("The extension ID is not a string");
        if (!isSendMessageOptions(args[2])) throw new TypeErrorConstructor("Invalid message options");
        return [target || null, args[1], null];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/sendMessage
    function tabMessageArguments(args) {
        if (args.length < 2 || !NumberIsInteger(args[0]) || args[0] < 0)
            throw new TypeErrorConstructor("Incorrect argument types for tabs.sendMessage.");
        const options = args[2] ?? null;
        if (options !== null) queryObject([options], "tabs.sendMessage", ["frameId", "documentId"], "options");
        return [args[0], args[1], options];
    }

    function isPlainObject(value) {
        return (
            value !== null && typeof value === "object" && call(ObjectPrototypeToString, value) === "[object Object]"
        );
    }

    function checkedStrings(values, error) {
        const strings = [];
        for (let i = 0, count = values.length; i < count; ++i) {
            const value = values[i];
            if (typeof value !== "string") throw new TypeErrorConstructor(error);
            call(ArrayPrototypePush, strings, value);
        }
        return strings;
    }

    // A listener can call suggest() more than once, even after the input has changed. The Hub
    // decides which callbacks are current. Only send the fields that the address bar can show.
    function suggest(token, items) {
        if (!ArrayIsArray(items)) return;
        const suggestions = [];
        for (let i = 0; i < items.length && i < 32; ++i) {
            const item = items[i];
            const content = item?.content;
            const description = item?.description;
            if (typeof content !== "string" || typeof description !== "string") continue;
            call(ArrayPrototypePush, suggestions, { content, description, deletable: item.deletable === true });
        }
        if (suggestions.length !== 0)
            call(PromisePrototypeThen, request("omnibox", "suggest", [token, suggestions]), undefined, error =>
                call(consoleError, console, `omnibox: ${errorMessage(error)}`)
            );
    }

    // A single required dictionary. Only its own enumerable properties supply values,
    // even when we normalize them in JS.
    function objectArgument(method, keys, parameter = "details", normalize = null, takesCallback = true) {
        return atMostArguments(
            method,
            1,
            args => {
                const object = { __proto__: null, ...queryObject(args, method, keys, parameter) };
                return [normalize === null ? object : normalize(object)];
            },
            takesCallback
        );
    }

    function queryObject(args, method, keys, parameter = "queryInfo") {
        const query = args[0];
        if (args.length !== 1 || !isPlainObject(query))
            throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
        checkPropertyNames(query, keys, parameter, method);
        return query;
    }

    // Firefox resolves relative URLs against the extension document making the call. The Hub
    // still checks which URLs the extension may use, and reports malformed URLs to the caller.
    function resolveExtensionPageURL(url, base) {
        if (typeof url !== "string") return url;
        try {
            return new URLConstructor(url, base ?? globalObject.location.href).href;
        } catch {
            return url;
        }
    }

    // Leave the caller's array untouched and pass other values on to the Hub for type checking.
    function mapArgumentArray(values, convert) {
        if (!ArrayIsArray(values)) return values;
        const result = [];
        for (let i = 0, count = values.length; i < count; ++i) call(ArrayPrototypePush, result, convert(values[i]));
        return result;
    }

    function navigationProperties(properties) {
        if (!isPlainObject(properties)) return properties;
        const { url, ...rest } = properties;
        // windows.create() can open a list of URLs.
        if (ArrayIsArray(url)) return { ...rest, url: mapArgumentArray(url, resolveExtensionPageURL) };
        return { ...rest, url: resolveExtensionPageURL(url) };
    }

    function windowGetArguments(method) {
        const takesId = method === "get";
        const name = `windows.${method}`;
        return atMostArguments(name, takesId ? 2 : 1, args => {
            const info = args[takesId ? 1 : 0];
            if (info != null) queryObject([info], name, ["populate", "windowTypes"], "getInfo");
            return takesId ? firstTwoArguments(args) : firstArgument(args);
        });
    }

    function windowCreateArguments(isChrome) {
        const keys = [
            "allowScriptsToClose",
            "cookieStoreId",
            "focused",
            "height",
            "incognito",
            "left",
            "state",
            "tabId",
            "titlePreface",
            "top",
            "type",
            "url",
            "width",
        ];
        if (isChrome) call(ArrayPrototypePush, keys, "setSelfAsOpener");
        return atMostArguments("windows.create", 1, args => {
            if (args[0] == null) return [null];
            const details = navigationProperties(queryObject(args, "windows.create", keys, "createData"));
            if (isChrome && details.setSelfAsOpener != null) {
                if (typeof details.setSelfAsOpener !== "boolean")
                    throw new TypeErrorConstructor("setSelfAsOpener must be a boolean");
                if (details.setSelfAsOpener) throw new ErrorConstructor("setSelfAsOpener is not supported");
            }
            return [details];
        });
    }

    function windowUpdateArguments(args) {
        const keys = ["drawAttention", "focused", "height", "left", "state", "titlePreface", "top", "width"];
        return [args[0], queryObject([args[1]], "windows.update", keys, "updateInfo")];
    }

    function tabNavigationArguments(method, isChrome) {
        const create = method === "create";
        const keys = create
            ? [
                  "active",
                  "cookieStoreId",
                  "discarded",
                  "index",
                  "muted",
                  "openInReaderMode",
                  "openerTabId",
                  "pinned",
                  "title",
                  "url",
                  "windowId",
              ]
            : [
                  "active",
                  "autoDiscardable",
                  "highlighted",
                  "loadReplace",
                  "muted",
                  "openerTabId",
                  "pinned",
                  "successorTabId",
                  "url",
              ];
        if (isChrome) call(ArrayPrototypePush, keys, "selected");
        return atMostArguments(`tabs.${method}`, create ? 1 : 2, args => {
            const normalized = create ? args : normalizeTabArguments(args);
            const properties = normalized[create ? 0 : 1];
            queryObject([properties], `tabs.${method}`, keys, `${method}Properties`);
            const details = navigationProperties(properties);
            if (create && details.openInReaderMode != null && typeof details.openInReaderMode !== "boolean")
                throw new TypeErrorConstructor("openInReaderMode must be a boolean");
            // The deprecated Chrome name still selects a tab unless active was supplied.
            if (isChrome && details.selected != null) {
                if (typeof details.selected !== "boolean") throw new TypeErrorConstructor("selected must be a boolean");
                details.active ??= details.selected;
                delete details.selected;
            }
            return create ? [details] : [normalized[0], details];
        });
    }

    function checkedTabId(id) {
        if (!NumberIsSafeInteger(id) || id < 0) throw new TypeErrorConstructor("Expected a non-negative integer");
        return id;
    }

    // Read the sequence before serializing it. An array's toJSON() could name an entirely different
    // set of tabs to move or close. Validate each element, including holes, before requesting anything.
    function checkedTabIds(ids) {
        return ArrayIsArray(ids) ? mapArgumentArray(ids, checkedTabId) : checkedTabId(ids);
    }

    function tabIdArgument(args) {
        return [checkedTabId(args[0])];
    }

    function tabIdsArgument(args) {
        return [checkedTabIds(args[0])];
    }

    function ungroupArguments(args) {
        const ids = checkedTabIds(args[0]);
        if (ArrayIsArray(ids) && ids.length === 0) throw new TypeErrorConstructor("At least one tab ID is required");
        return [ids];
    }

    function moveTabArguments(args) {
        const { index, windowId } = queryObject([args[1]], "tabs.move", ["windowId", "index"], "moveProperties");
        if (!NumberIsInteger(index) || index < -1)
            throw new TypeErrorConstructor("index must be an integer of at least -1");
        return [checkedTabIds(args[0]), { index, windowId }];
    }

    function highlightTabArguments(args) {
        const { windowId, tabs, populate } = {
            __proto__: null,
            ...queryObject(args, "tabs.highlight", ["windowId", "tabs", "populate"], "highlightInfo"),
        };
        if (!ArrayIsArray(tabs) && !NumberIsSafeInteger(tabs))
            throw new TypeErrorConstructor("Expected a tab index or list of indices");
        return [{ windowId, tabs: mapArgumentArray(tabs, checkedTabId), populate }];
    }

    function duplicateTabArguments(args) {
        if (args[1] == null) return [args[0], null];
        const { active, index } = queryObject([args[1]], "tabs.duplicate", ["active", "index"], "duplicateProperties");
        // Firefox clamps the position of a duplicate to the strip even for a negative index.
        if (index != null && !NumberIsInteger(index)) throw new TypeErrorConstructor("index must be an integer");
        return [args[0], { active, index: index == null ? null : MathMax(0, index) }];
    }

    function injectionSource(source) {
        if (!isPlainObject(source)) return source;
        const { file, ...rest } = source;
        return { ...rest, file: resolveExtensionPageURL(file) };
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extensionTypes/InjectDetails
    function tabInjectionArguments(method, cloneResult = false) {
        const keys = ["code", "file", "allFrames", "frameId", "matchAboutBlank", "runAt", "cssOrigin"];
        return atMostArguments(method, 2, args => {
            const normalized = normalizeTabArguments(args);
            const details = queryObject([normalized[1]], method, keys, "details");
            const source = injectionSource(details);
            if (cloneResult) source.cloneResult = true;
            return [normalized[0], source];
        });
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/moveInSuccession
    // The reference tab can be omitted even when the caller provides options.
    function successionArguments(args) {
        const ids = args[0];
        let reference = args[1];
        let options = args[2];
        if (isPlainObject(reference) && options == null) {
            options = reference;
            reference = null;
        }
        if (options != null) queryObject([options], "tabs.moveInSuccession", ["append", "insert"], "options");
        if (!ArrayIsArray(ids) || ids.length === 0)
            throw new TypeErrorConstructor("Expected a non-empty list of tab IDs");
        if (reference != null && reference !== -1) checkedTabId(reference);
        return [checkedTabIds(ids), reference ?? null, options ?? null];
    }

    function normalizeTabQuery(args) {
        return [queryObject(args, "tabs.query", bootstrap.tabQueryKeys)];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/update
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/reload
    // The arguments are ([tabId,] properties), where the tab is the current one without an ID.
    function normalizeTabArguments(args) {
        // The tab ID and the callback can both be omitted.
        if (args.length === 2 && args[1] == null && isPlainObject(args[0])) return [null, args[0]];
        if (args.length >= 2 || typeof args[0] === "number") return [args[0] ?? null, args[1] ?? null];
        return [null, args[0] ?? null];
    }

    function reloadArguments(args) {
        const normalized = normalizeTabArguments(args);
        if (normalized[1] !== null) queryObject([normalized[1]], "tabs.reload", ["bypassCache"], "reloadProperties");
        return normalized;
    }

    function zoomSettingsArguments(args) {
        const normalized = normalizeTabArguments(args);
        queryObject([normalized[1]], "tabs.setZoomSettings", ["mode", "scope", "defaultZoomFactor"], "zoomSettings");
        return normalized;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/alarms/create
    // The arguments are ([name,] alarmInfo).
    function normalizeAlarmCreateArguments(args) {
        const name = args.length === 2 ? args[0] : null;
        const info = args[args.length - 1];
        if (
            args.length > 2 ||
            (name != null && typeof name !== "string") ||
            info === null ||
            typeof info !== "object" ||
            ArrayIsArray(info)
        )
            throw new TypeErrorConstructor("Incorrect argument types for alarms.create.");
        const keys = ["when", "delayInMinutes", "periodInMinutes"];
        checkPropertyNames(info, keys, "alarmInfo", "alarms.create");
        // JSON would turn NaN and infinities into null, which the Hub treats as an omitted time.
        const times = ObjectCreate(null);
        for (let i = 0; i < keys.length; ++i) {
            const key = keys[i];
            const value = info[key];
            if (value == null) continue;
            if (!NumberIsFinite(value)) throw new TypeErrorConstructor(`${key} is not a finite number`);
            times[key] = value;
        }
        return [name, times];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/setZoom
    // The arguments are ([tabId,] value), where the value is a number too.
    function zoomArguments(args) {
        if (args[1] != null) return [args[0] ?? null, args[1]];
        return [null, args[0] ?? null];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/captureVisibleTab
    function captureArguments(name, isChrome) {
        const method = `tabs.${name}`;
        return atMostArguments(method, 2, args => {
            let id = args[0];
            let options = args[1];
            if (isPlainObject(id) && options == null) {
                options = id;
                id = null;
            }
            if (id != null && !NumberIsInteger(id))
                throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
            if (options != null) queryObject([options], method, ["format", "quality", "rect", "scale"], "options");
            const format = options?.format ?? (isChrome ? "jpeg" : "png");
            const quality = options?.quality ?? 92;
            if (format !== "jpeg" && format !== "png") throw new TypeErrorConstructor("Invalid image format");
            if (!NumberIsInteger(quality) || quality < 0 || quality > 100)
                throw new TypeErrorConstructor("Image quality must be an integer from 0 to 100");
            const rect = options?.rect ?? null;
            if (rect !== null) queryObject([rect], method, ["x", "y", "width", "height"], "rect");
            const scale = options?.scale ?? 0;
            if (!NumberIsFinite(scale)) throw new TypeErrorConstructor("Invalid image scale");
            return [id ?? null, format === "jpeg" ? quality : null, rect, scale];
        });
    }

    // The time of a date in a history or download query in milliseconds since the epoch. Pass invalid dates
    // through as "invalid" so the Hub can name the offending argument in its error.
    function queryTime(value, allowNegative = false) {
        if (value == null) return null;
        if (typeof value === "number")
            return NumberIsInteger(value) && (allowNegative || value >= 0) ? value : "invalid";
        if (typeof value === "string") {
            if (call(RegExpPrototypeExec, /^\d+$/, value) !== null) value = NumberParseInt(value, 10);
            value = new DateConstructor(value);
        }
        // Date's constructor would also accept booleans and arrays, which the API does not.
        try {
            const time = call(DatePrototypeGetTime, value);
            return NumberIsFinite(time) ? time : "invalid";
        } catch {
            return "invalid";
        }
    }

    function topSitesArguments(args) {
        const keys = [
            "limit",
            "includeBlocked",
            "includeFavicon",
            "includePinned",
            "includeSearchShortcuts",
            "newtab",
            "onePerDomain",
        ];
        const options = args[0] ?? {};
        if (!isPlainObject(options)) throw new TypeErrorConstructor("Incorrect argument types for topSites.get.");
        checkPropertyNames(options, keys, "options", "topSites.get");
        const values = { __proto__: null, ...options };
        const limit = values.limit ?? 12;
        if (!NumberIsInteger(limit) || limit < 1 || limit > 100)
            throw new TypeErrorConstructor("limit must be an integer from 1 to 100");
        for (let i = 1; i < keys.length; ++i) {
            const value = values[keys[i]];
            if (value != null && typeof value !== "boolean")
                throw new TypeErrorConstructor(`${keys[i]} must be a boolean`);
        }
        // There are no pinned, blocked or search shortcut entries on Ladybird's new tab page.
        const onePerDomain = values.newtab || (values.onePerDomain ?? true);
        return [{ limit, onePerDomain, includeFavicon: values.includeFavicon ?? false }];
    }

    // The query of history.search(), with its dates in milliseconds.
    function historyQuery(query) {
        const { text, startTime, endTime, maxResults } = query;
        if (maxResults != null && !NumberIsInteger(maxResults))
            throw new TypeErrorConstructor("maxResults must be an integer of at least 1");
        return { text, startTime: queryTime(startTime), endTime: queryTime(endTime), maxResults };
    }

    function checkedCalls(namespaceName) {
        // Check before promiseFunction removes the callback; a null slot before it is still an extra argument.
        return (name, count, takesCallback, invoke) =>
            (...args) => {
                if (args.length > count + (takesCallback ? 1 : 0))
                    throw new TypeErrorConstructor(`Incorrect argument types for ${namespaceName}.${name}.`);
                return ReflectApply(invoke, undefined, args);
            };
    }

    // Validate the argument count before normalization drops extra arguments. A null or undefined callback
    // can stand in for an omitted one.
    function atMostArguments(method, count, normalize, takesCallback = true) {
        return args => {
            if (takesCallback && args.length === count + 1 && args[count] == null) args.length = count;
            if (args.length > count) throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
            return normalize ? normalize(args) : args;
        };
    }

    // The arguments of a function that takes one, which the Hub reads as null if it is left out.
    function firstArgument(args) {
        return [args[0] ?? null];
    }

    // An invalid scope must not cause set() or clear() to change the regular setting.
    function settingArguments(setting, operation, keys) {
        const method = `types.Setting.${operation}`;
        return atMostArguments(method, 1, args => {
            const details = queryObject(args, method, keys, "details");
            if (operation === "get") {
                const { incognito } = details;
                if (incognito != null && typeof incognito !== "boolean")
                    throw new TypeErrorConstructor("incognito is not a boolean");
                return [setting, { incognito }];
            }
            const { scope } = details;
            if (scope != null && typeof scope !== "string") throw new TypeErrorConstructor("scope is not a string");
            if (operation === "clear") return [setting, { scope }];
            if (!("value" in details)) throw new TypeErrorConstructor("The value property is required");
            return [setting, { scope, value: details.value }];
        });
    }

    function permissionArguments(method) {
        return objectArgument(
            `permissions.${method}`,
            ["permissions", "origins", "data_collection"],
            "permissions",
            details => {
                const strings = (values, name) => {
                    const error = `${name} must be an array of strings`;
                    if (!ArrayIsArray(values)) throw new TypeErrorConstructor(error);
                    return checkedStrings(values, error);
                };
                if (details.permissions != null) details.permissions = strings(details.permissions, "permissions");
                if (details.origins != null) details.origins = strings(details.origins, "origins");
                if (details.data_collection != null)
                    details.data_collection = dataCollectionCategories(method, details.data_collection);
                return details;
            }
        );
    }

    function dataCollectionCategories(method, categories) {
        const invalid = (path, reason) => {
            throw new ErrorConstructor(
                `Type error for parameter permissions (Error processing data_collection${path}: ${reason}) for permissions.${method}.`
            );
        };
        if (!ArrayIsArray(categories)) invalid("", `Expected array instead of ${JSONStringify(categories)}`);
        const { common, optionalOnly } = bootstrap.dataCollection;
        const validated = [];
        for (let i = 0; i < categories.length; ++i) {
            const name = categories[i];
            if (typeof name !== "string") invalid(`.${i}`, `Expected string instead of ${JSONStringify(name)}`);
            if (name !== optionalOnly && !call(ArrayPrototypeIncludes, common, name)) {
                let choices = "";
                for (let j = 0; j < common.length; ++j) choices += (j ? ", " : "") + JSONStringify(common[j]);
                invalid(
                    `.${i}`,
                    `Value ${JSONStringify(name)} must either: be one of [${choices}], or be one of [${JSONStringify(optionalOnly)}]`
                );
            }
            call(ArrayPrototypePush, validated, name);
        }
        return validated;
    }

    // A malformed or inherited filter must not become an unfiltered removal during serialization.
    // Check non-enumerable properties too, including filters we don't support.
    function browsingDataKeys(input, allowed, method) {
        if (!isPlainObject(input)) throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
        const keys = ObjectGetOwnPropertyNames(input);
        for (let i = 0; i < keys.length; ++i) {
            if (!call(ArrayPrototypeIncludes, allowed, keys[i]))
                throw new TypeErrorConstructor(`Unexpected property "${keys[i]}" for ${method}.`);
        }
        for (let i = 0; i < allowed.length; ++i) {
            const key = allowed[i];
            if (key in input && !ObjectHasOwn(input, key))
                throw new TypeErrorConstructor(`Inherited property "${key}" for ${method}.`);
        }
        return keys;
    }

    // A serializer on Array.prototype could drop an empty list of hostnames, turning a no-op into a full clear.
    // Only shadow it on our copies, including the outer argument list.
    function browsingDataArray(values) {
        ObjectDefineProperty(values, "toJSON", { __proto__: null, value: undefined });
        return values;
    }

    function browsingDataOptions(input, method) {
        const invalid = "Invalid browsingData removal options";
        const keys = browsingDataKeys(input, ["since", "hostnames", "originTypes", "cookieStoreId"], method);
        if ("origins" in input || "excludeOrigins" in input) throw new TypeErrorConstructor(invalid);
        const options = ObjectCreate(null);
        for (let i = 0; i < keys.length; ++i) options[keys[i]] = input[keys[i]];
        const { since, hostnames, originTypes, cookieStoreId } = options;
        if (since != null && (!NumberIsSafeInteger(since) || since < 0)) throw new TypeErrorConstructor(invalid);
        if (cookieStoreId != null && typeof cookieStoreId !== "string") throw new TypeErrorConstructor(invalid);
        if (hostnames != null) {
            if (!ArrayIsArray(hostnames)) throw new TypeErrorConstructor(invalid);
            options.hostnames = browsingDataArray(checkedStrings(hostnames, invalid));
        }
        if (originTypes != null) {
            const types = ObjectCreate(null);
            const keys = browsingDataKeys(originTypes, ["unprotectedWeb", "protectedWeb", "extension"], method);
            for (let i = 0; i < keys.length; ++i) {
                const value = originTypes[keys[i]];
                if (typeof value !== "boolean" && value != null) throw new TypeErrorConstructor(invalid);
                types[keys[i]] = value;
            }
            options.originTypes = types;
        }
        return options;
    }

    function removeBrowsingDataArguments(args, method, type) {
        const options = browsingDataOptions(args[0], method);
        if (type !== null) return browsingDataArray([options, { __proto__: null, [type]: true }]);
        const types = ObjectCreate(null);
        const data = args[1];
        const keys = browsingDataKeys(
            data,
            [
                "appcache",
                "cache",
                "cacheStorage",
                "cookies",
                "downloads",
                "fileSystems",
                "formData",
                "history",
                "indexedDB",
                "localStorage",
                "passwords",
                "pluginData",
                "serverBoundCertificates",
                "serviceWorkers",
                "webSQL",
            ],
            method
        );
        for (let i = 0; i < keys.length; ++i) {
            const value = data[keys[i]];
            if (value != null && typeof value !== "boolean")
                throw new TypeErrorConstructor("Invalid browsingData type selection");
            if (value) types[keys[i]] = true;
        }
        return browsingDataArray([options, types]);
    }

    function dnsArguments(args) {
        const hostname = args[0];
        const flags = args[1] ?? [];
        const error = "dns.resolve() takes a hostname and a list of flags";
        if (typeof hostname !== "string" || !ArrayIsArray(flags)) throw new TypeErrorConstructor(error);
        return [hostname, checkedStrings(flags, error)];
    }

    function identityArguments(args) {
        const details = args[0];
        if (args.length !== 1 || details === null || typeof details !== "object" || ArrayIsArray(details))
            throw new TypeErrorConstructor("Incorrect argument types for identity.launchWebAuthFlow.");
        const invalid = reason => {
            throw new TypeErrorConstructor(
                `Type error for parameter details (${reason}) for identity.launchWebAuthFlow.`
            );
        };
        const { url, interactive } = details;
        if (!("url" in details)) invalid('Property "url" is required');
        if (typeof url !== "string") invalid(`Error processing url: Expected string instead of ${JSONStringify(url)}`);
        if (!call(RegExpPrototypeExec, /^https?:\/\/.*$/, url))
            invalid(`Error processing url: String ${JSONStringify(url)} must match /^https?:\\/\\/.*$/`);
        try {
            new URLConstructor(url);
        } catch {
            invalid(`Error processing url: TypeError: URL constructor: ${url} is not a valid URL.`);
        }
        if (interactive != null && typeof interactive !== "boolean")
            invalid(`Error processing interactive: Expected boolean instead of ${JSONStringify(interactive)}`);
        const keys = ObjectKeys(details);
        for (let i = 0; i < keys.length; ++i) {
            if (keys[i] !== "url" && keys[i] !== "interactive") invalid(`Unexpected property "${keys[i]}"`);
        }
        return [{ url: call(StringPrototypeToWellFormed, url), interactive: interactive ?? false }];
    }

    function firstTwoArguments(args) {
        return [args[0] ?? null, args[1] ?? null];
    }

    // What a function that resolves with nothing resolves with, whatever the Hub answers.
    function nothing() {
        return undefined;
    }

    // The Hub answers null for nothing, which these functions resolve with as undefined.
    function undefinedForNull(result) {
        return result === null ? undefined : result;
    }

    function buildAlarms() {
        const alarmsFunction = hubFunctions("alarms");
        const alarmName = method =>
            atMostArguments(method, 1, args => {
                if (args[0] != null && typeof args[0] !== "string")
                    throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
                return firstArgument(args);
            });
        return {
            create: alarmsFunction("create", normalizeAlarmCreateArguments, undefinedForNull),
            get: alarmsFunction("get", alarmName("alarms.get"), undefinedForNull),
            getAll: alarmsFunction("getAll", atMostArguments("alarms.getAll", 0)),
            clear: alarmsFunction("clear", alarmName("alarms.clear")),
            clearAll: alarmsFunction("clearAll", atMostArguments("alarms.clearAll", 0)),
            onAlarm: onAlarm.event,
        };
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/DownloadItem
    // The Hub only returns downloads started by this extension. Add its details here so the name and ID
    // cross the process boundary once, instead of once per search result.
    function withDownloadDetails(items) {
        for (let i = 0; i < items.length; ++i) {
            items[i].byExtensionId = bootstrap.id;
            items[i].byExtensionName = bootstrap.manifest.name;
            // The Hub only sends a second URL when the download was redirected.
            items[i].finalUrl ??= items[i].url;
        }
        return items;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/search
    // Run extension-supplied regular expressions in the renderer, as for webNavigation URL filters.
    function downloadPattern(pattern, name, flags = "i") {
        if (pattern == null) return null;
        if (typeof pattern !== "string") throw new TypeErrorConstructor(`${name} is not a string`);
        try {
            return new RegExpConstructor(pattern, flags);
        } catch {
            throw new ErrorConstructor(`Invalid ${name}`);
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/DownloadQuery
    // Check filters before serializing them. Dropping a misspelled field or converting a
    // Date to a matching startTime can erase downloads the extension wanted to keep.
    const downloadQueryTypes = {
        id: "number",
        url: "string",
        urlRegex: "string",
        finalUrl: "string",
        finalUrlRegex: "string",
        filename: "string",
        filenameRegex: "string",
        mime: "string",
        error: "string",
        danger: "string",
        cookieStoreId: "string",
        state: "string",
        startTime: "string",
        endTime: "string",
        startedBefore: "time",
        startedAfter: "time",
        endedBefore: "time",
        endedAfter: "time",
        bytesReceived: "number",
        fileSize: "number",
        totalBytes: "number",
        totalBytesGreater: "number",
        totalBytesLess: "number",
        paused: "boolean",
        exists: "boolean",
        limit: "number",
        query: "strings",
        orderBy: "strings",
    };
    const downloadQueryKeys = ObjectKeys(downloadQueryTypes);

    function downloadQuery(input, method) {
        const query = { __proto__: null, ...input };
        const keys = checkPropertyNames(query, downloadQueryKeys, "query", method);
        for (let i = 0; i < keys.length; ++i) {
            const key = keys[i];
            const value = query[key];
            if (value == null) continue;
            const type = downloadQueryTypes[key];
            if (type === "time") {
                query[key] = queryTime(value);
            } else if (type === "strings") {
                const error = `${key} is not a list of strings`;
                if (!ArrayIsArray(value)) throw new TypeErrorConstructor(error);
                query[key] = checkedStrings(value, error);
            } else if (typeof value !== type || (type === "number" && !NumberIsFinite(value))) {
                throw new TypeErrorConstructor(`The ${key} is not a ${type}`);
            } else if (key === "danger" || key === "error") {
                const values =
                    key === "danger" ? schemaEnums.downloads.DangerType : schemaEnums.downloads.InterruptReason;
                if (!call(ArrayPrototypeIncludes, values, value))
                    throw new TypeErrorConstructor(`Invalid enumeration value ${JSONStringify(value)} for ${key}`);
            }
        }
        return query;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads/getFileIcon
    async function getFileIcon(args) {
        const id = args[0];
        const options = args[1] ?? {};
        if (!NumberIsSafeInteger(id) || !isPlainObject(options))
            throw new TypeErrorConstructor("Incorrect argument types for downloads.getFileIcon.");
        checkPropertyNames(options, ["size"], "options", "downloads.getFileIcon");
        const size = options.size ?? 32;
        if (!NumberIsInteger(size) || size < 1 || size > 127)
            throw new TypeErrorConstructor("size must be an integer from 1 to 127");

        // Ask the Hub for the same downloads this extension can see in search(). The file
        // itself need not exist yet, as an extension can ask from its onCreated listener.
        const items = await request("downloads", "search", [{ id }]);
        if (items.length === 0) throw new ErrorConstructor(`Invalid download id ${id}`);
        const path = items[0].filename;
        const start =
            MathMax(call(StringPrototypeLastIndexOf, path, "/"), call(StringPrototypeLastIndexOf, path, "\\")) + 1;
        const dot = call(StringPrototypeLastIndexOf, path, ".");
        const extension = dot > start ? call(StringPrototypeSlice, path, dot + 1) : "";

        // Draw the same folded page and file extension as about:downloads.
        const canvas = new OffscreenCanvasConstructor(size, size);
        const context = canvas.getContext("2d");
        context.scale(size / 34, size / 34);
        context.translate(3, 0);
        const page = new Path2DConstructor("M4.5 .5h13l10 10v19a4 4 0 0 1-4 4h-19a4 4 0 0 1-4-4v-25a4 4 0 0 1 4-4z");
        context.fillStyle = "#f5f5f7";
        context.fill(page);
        context.strokeStyle = "#8a93a3";
        context.stroke(page);
        context.stroke(new Path2DConstructor("M17.5 .5v6a4 4 0 0 0 4 4h6"));
        if (extension.length > 0 && extension.length <= 4) {
            context.font = "bold 8px sans-serif";
            context.textAlign = "center";
            context.fillStyle = "#404855";
            context.fillText(call(StringPrototypeToUpperCase, extension), 14, 28, 25);
        }
        const blob = await canvas.convertToBlob();
        return `data:image/png;base64,${(await blob.bytes()).toBase64()}`;
    }

    async function queryDownloads(input, method) {
        const erase = method === "downloads.erase";
        const query = downloadQuery(input, method);
        const filename = downloadPattern(query.filenameRegex, "filenameRegex");
        const url = downloadPattern(query.urlRegex, "urlRegex");
        // Chromium's finalUrlRegex is case-sensitive.
        const finalUrl = downloadPattern(query.finalUrlRegex, "finalUrlRegex", "");
        delete query.filenameRegex;
        delete query.urlRegex;
        delete query.finalUrlRegex;
        if (filename === null && url === null && finalUrl === null) {
            if (erase) return request("downloads", "erase", [query]);
            return withDownloadDetails(await request("downloads", "search", [query]));
        }

        // The limit counts only downloads that also match the regular expressions.
        const limit = query.limit;
        if (limit != null && (!NumberIsInteger(limit) || limit < 0))
            throw new TypeErrorConstructor("The limit is not a non-negative integer");
        delete query.limit;
        const items = withDownloadDetails(await request("downloads", "search", [query]));
        const matches = [];
        for (let i = 0; i < items.length; ++i) {
            const item = items[i];
            if (erase && item.state === "in_progress") continue;
            if (filename !== null && call(RegExpPrototypeExec, filename, item.filename) === null) continue;
            if (url !== null && call(RegExpPrototypeExec, url, item.url) === null) continue;
            if (finalUrl !== null && call(RegExpPrototypeExec, finalUrl, item.finalUrl) === null) continue;
            call(ArrayPrototypePush, matches, erase ? item.id : item);
            if (matches.length === limit) break;
        }
        // The Hub checks the selected IDs against the extension's downloads again before erasing them.
        if (erase) return request("downloads", "erase", [matches]);
        return matches;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/InjectionTarget
    // Reject a misspelled frame selector before it can default to the top frame.
    function scriptingInjectionArguments(method) {
        const keys =
            method === "scripting.executeScript"
                ? ["target", "files", "func", "args", "injectImmediately", "world"]
                : ["target", "files", "css", "origin"];
        return atMostArguments(method, 1, args => {
            const { files, target, ...rest } = queryObject(args, method, keys, "injection");
            queryObject([target], method, ["tabId", "frameIds", "documentIds", "allFrames"], "target");
            return [{ ...rest, target, files: mapArgumentArray(files, resolveExtensionPageURL) }];
        });
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/executeScript
    // The details go to the Hub with func as the source text of a script that calls it with args. The arguments are in
    // the script as the text of their JSON, which it parses, so that no argument is ever part of the source text.
    function scriptInjectionDetails(details) {
        const { func, args, ...hubDetails } = details;
        const hasArgs = args !== undefined && args !== null;
        if (hubDetails.files !== undefined && hubDetails.files !== null && hasArgs)
            throw new ErrorConstructor("'args' may not be used with file injections.");
        if (hasArgs && !ArrayIsArray(args)) throw new TypeErrorConstructor("'args' must be an array.");
        hubDetails.func = null;
        if (func !== undefined && func !== null) {
            let argsJSON = "[]";
            try {
                if (hasArgs) argsJSON = JSONStringify(args);
            } catch {
                throw new ErrorConstructor("Unserializable arguments.");
            }
            const source = call(FunctionPrototypeToString, func);
            hubDetails.func = `(${source}).apply(undefined, JSON.parse(${JSONStringify(argsJSON)}));`;
        }
        return hubDetails;
    }

    // A structured clone is a string even when the script returned null or undefined. A null on the wire
    // means serialization failed.
    function decodeScriptResult(value) {
        if (value === null) throw new ErrorConstructor("The script result could not be cloned");
        return decodeMessage(value);
    }

    function tabScriptResults(results) {
        for (let i = 0; i < results.length; ++i) {
            try {
                results[i] = decodeScriptResult(results[i]);
            } catch {
                // The script already ran. Keep the legacy null placeholder even when only
                // one frame replied, as tabs.executeScript has no per-frame error field.
                results[i] = null;
            }
        }
        return results;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/InjectionResult
    // NB: The Hub gives the message of what the scripts of a frame threw, which its result has as an Error.
    function scriptingResults(results, isChrome) {
        for (let i = 0; i < results.length; ++i) {
            if (typeof results[i].error === "string") results[i].error = new ErrorConstructor(results[i].error);
            else if (!isChrome) {
                try {
                    results[i].result = decodeScriptResult(results[i].result);
                } catch (error) {
                    // Reject a single failed result like Firefox. With multiple results, report the error
                    // on its frame so an uncloneable value cannot hide another frame's result.
                    if (results.length === 1) throw error;
                    delete results[i].result;
                    results[i].error = error;
                }
            }
        }
        return results;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy
    // The Hub forgets a script when its page goes away. Until then its handle can unregister it once, even
    // while the first call is still waiting for the Hub.
    function registerScript(namespace, args, isChrome) {
        let options = args[0] ?? null;
        if (isPlainObject(options)) {
            const { js, css, ...rest } = options;
            options = {
                ...rest,
                js: mapArgumentArray(js, injectionSource),
                css: mapArgumentArray(css, injectionSource),
            };
        }
        return call(PromisePrototypeThen, request(namespace, "register", [options]), id => {
            let isUnregistered = false;
            const unregister = async () => {
                if (isUnregistered) {
                    const name = namespace === "contentScripts" ? "Content script" : "User script";
                    throw new ErrorConstructor(`${name} already unregistered`);
                }
                isUnregistered = true;
                await request(namespace, "unregister", [id]);
            };
            // Outside the chrome namespace, unregister() ignores its arguments.
            return { unregister: isChrome ? promiseFunction(true, unregister) : unregister };
        });
    }

    function buildContentScripts(isChrome) {
        return { register: promiseFunction(isChrome, args => registerScript("contentScripts", args, isChrome)) };
    }

    function buildUserScripts(isChrome) {
        return { register: promiseFunction(takesCallbacks, args => registerScript("userScripts", args, isChrome)) };
    }

    // Store paths relative to the extension root. Keep the leading slash so a filename containing
    // a colon cannot turn into a URL scheme. A path starting with // needs the full URL.
    function registeredFilePath(file, base) {
        const url = resolveExtensionPageURL(file, base);
        if (
            typeof url === "string" &&
            call(StringPrototypeStartsWith, url, bootstrap.baseURL) &&
            !call(StringPrototypeStartsWith, url, bootstrap.baseURL + "/")
        )
            return call(StringPrototypeSlice, url, bootstrap.baseURL.length - 1);
        return url;
    }

    // Older registrations may omit the leading slash. Make them safe to pass back to
    // updateContentScripts() even if the caller lives in a subdirectory.
    function registeredScripts(scripts) {
        const fromRoot = file => registeredFilePath(file, bootstrap.baseURL);
        for (let i = 0; i < scripts.length; ++i) {
            const script = scripts[i];
            if (ObjectHasOwn(script, "js")) script.js = mapArgumentArray(script.js, fromRoot);
            if (ObjectHasOwn(script, "css")) script.css = mapArgumentArray(script.css, fromRoot);
        }
        return scripts;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting
    function buildScripting(isChrome) {
        const scriptingFunction = hubFunctions("scripting");
        const scriptArguments = scriptingInjectionArguments("scripting.executeScript");
        // Check the whole batch before registering or updating any scripts.
        const scriptKeys = [
            "id",
            "matches",
            "excludeMatches",
            "js",
            "css",
            "cssOrigin",
            "allFrames",
            "matchOriginAsFallback",
            "runAt",
            "world",
            "persistAcrossSessions",
        ];
        const registrations = method =>
            atMostArguments(method, 1, args => {
                const scripts = args[0];
                if (!ArrayIsArray(scripts)) throw new TypeErrorConstructor("scripts is not an array");
                return [
                    mapArgumentArray(scripts, script => {
                        const { js, css, ...options } = queryObject([script], method, scriptKeys, "scripts");
                        return {
                            ...options,
                            js: mapArgumentArray(js, registeredFilePath),
                            css: mapArgumentArray(css, registeredFilePath),
                        };
                    }),
                ];
            });
        // An omitted filter selects all scripts, so reject misspelled properties before unregistering anything.
        const scriptFilter = method =>
            atMostArguments(method, 1, args => {
                if (args[0] == null) return [null];
                const { ids } = queryObject(args, method, ["ids"], "filter");
                if (ids == null) return [null];
                if (!ArrayIsArray(ids)) throw new TypeErrorConstructor("ids is not an array");
                return [{ ids: checkedStrings(ids, "A script ID must be a string") }];
            });
        return {
            executeScript: promiseFunction(takesCallbacks, args => {
                // NB: The request goes to the Hub as the function is called, as a listener of webNavigation.onCommitted
                //     that calls it holds the parser start of the page only until it returns.
                const injection = scriptArguments(args)[0];
                let details;
                try {
                    details = scriptInjectionDetails(injection);
                } catch (error) {
                    return new PromiseConstructor((resolve, reject) => reject(error));
                }
                details.cloneResult = !isChrome;
                return call(PromisePrototypeThen, request("scripting", "executeScript", [details]), results =>
                    scriptingResults(results, isChrome)
                );
            }),
            insertCSS: scriptingFunction("insertCSS", scriptingInjectionArguments("scripting.insertCSS"), nothing),
            removeCSS: scriptingFunction("removeCSS", scriptingInjectionArguments("scripting.removeCSS"), nothing),
            registerContentScripts: scriptingFunction(
                "registerContentScripts",
                registrations("scripting.registerContentScripts"),
                nothing
            ),
            getRegisteredContentScripts: scriptingFunction(
                "getRegisteredContentScripts",
                scriptFilter("scripting.getRegisteredContentScripts"),
                registeredScripts
            ),
            updateContentScripts: scriptingFunction(
                "updateContentScripts",
                registrations("scripting.updateContentScripts"),
                nothing
            ),
            unregisterContentScripts: scriptingFunction(
                "unregisterContentScripts",
                scriptFilter("scripting.unregisterContentScripts"),
                nothing
            ),
        };
    }

    // A missing key selects every item for the two reads. Only get() takes an object of defaults.
    function storageKeys(method, args) {
        const keys = args[0];
        if (keys == null && method !== "remove") return [null];
        if (typeof keys === "string") return [keys];
        if (ArrayIsArray(keys)) return [checkedStrings(keys, "A storage key must be a string")];
        // NB: Send the keys apart from the defaults, as undefined still names a key to get but JSON omits it.
        if (method === "get" && isPlainObject(keys)) return [ObjectKeys(keys), keys];
        throw new TypeErrorConstructor(`Incorrect argument types for storage.StorageArea.${method}.`);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/set
    function normalizeStorageSetArguments(args) {
        if (!isPlainObject(args[0])) throw new TypeErrorConstructor("The items must be a plain object");
        return [args[0]];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/managed
    // No policies are configured. Chromium sees an empty, read-only area in that case, while
    // Firefox reports the missing managed storage manifest for get() and getKeys().
    function buildManagedStorage(isChrome) {
        const method = (name, count, perform) =>
            stubFunction(takesCallbacks, atMostArguments(`storage.StorageArea.${name}`, count, perform));
        const checkManifest = () => {
            if (!isChrome) throw new ErrorConstructor("Managed storage manifest not found");
        };
        const readOnly = () => {
            throw new ErrorConstructor(isChrome ? "This is a read-only store." : "storage.managed is read-only");
        };
        return {
            get: method("get", 1, args => {
                const keys = storageKeys("get", args);
                checkManifest();
                // As with the other areas, the caller gets a copy of the defaults.
                return keys.length === 2 ? JSONParse(serialize(keys[1])) : {};
            }),
            getKeys: method("getKeys", 0, () => {
                checkManifest();
                return [];
            }),
            getBytesInUse: method("getBytesInUse", 1, args => {
                storageKeys("getBytesInUse", args);
                return 0;
            }),
            set: method("set", 1, args => {
                normalizeStorageSetArguments(args);
                readOnly();
            }),
            remove: method("remove", 1, args => {
                storageKeys("remove", args);
                readOnly();
            }),
            clear: method("clear", 0, readOnly),
            onChanged: makeEvent().event,
        };
    }

    // Keep ordinary JSON items in their original representation, including for getBytesInUse(). Use the
    // structured clone format of extension messages for a value that JSON would change. Check descriptors
    // so that it is only the actual serialization that runs getters.
    function needsStorageClone(value, seen, depth = 0) {
        if (typeof value === "number") return !NumberIsFinite(value) || ObjectIs(value, -0);
        if (value === null || typeof value !== "object") return value === undefined || typeof value === "bigint";
        const array = ArrayIsArray(value);
        const prototype = ObjectGetPrototypeOf(value);
        if (!array && prototype !== ObjectPrototype && prototype !== null) return true;
        seen ??= new WeakSetConstructor();
        if (depth >= 64 || "toJSON" in value || call(WeakSetPrototypeHas, seen, value)) return true;
        call(WeakSetPrototypeAdd, seen, value);
        const keys = ObjectKeys(value);
        if (array && keys.length !== value.length) return true;
        for (let i = 0; i < keys.length; ++i) {
            if (array && keys[i] !== StringConstructor(i)) return true;
            const descriptor = ObjectGetOwnPropertyDescriptor(value, keys[i]);
            if (descriptor === undefined || !ObjectHasOwn(descriptor, "value")) return true;
            if (needsStorageClone(descriptor.value, seen, depth + 1)) return true;
        }
        return false;
    }

    function encodeStorageItems(items, namespace, method, isChrome) {
        const structured = !isChrome && namespace !== "storage.sync";
        const json = ObjectCreate(null);
        let clones;
        const entries = ObjectEntries(items);
        for (let i = 0; i < entries.length; ++i) {
            const key = entries[i][0];
            const value = entries[i][1];
            // Firefox keeps an undefined item in the local and session areas. Sync turns it into
            // null. An undefined default still selects a local item but supplies no fallback.
            if (value === undefined) {
                if (isChrome || (namespace === "storage.local" && method === "get")) continue;
                if (structured) {
                    clones ??= ObjectCreate(null);
                    clones[key] = null;
                } else {
                    json[key] = null;
                }
                continue;
            }
            if (!structured || !needsStorageClone(value)) {
                json[key] = value;
                continue;
            }
            const encoded = encodeMessage(value, false);
            if (encoded === undefined) throw new ErrorConstructor("The storage item is too large");
            clones ??= ObjectCreate(null);
            clones[key] = encoded;
        }
        return clones === undefined ? json : [json, clones];
    }

    // A null in the structured group represents undefined. The JSON group carries actual nulls.
    function decodeStorageClone(value) {
        return value === null ? undefined : decodeMessage(value);
    }

    function decodeStorageItems(items) {
        if (!ArrayIsArray(items)) return items;
        const json = items[0];
        const entries = ObjectEntries(items[1]);
        for (let i = 0; i < entries.length; ++i) {
            // A storage key can be "__proto__".
            ObjectDefineProperty(json, entries[i][0], {
                value: decodeStorageClone(entries[i][1]),
                writable: true,
                enumerable: true,
                configurable: true,
            });
        }
        return json;
    }

    function storageRequest(namespaceName, functionName, args, isChrome) {
        if (functionName !== "set" && !(functionName === "get" && args.length === 2))
            return request(namespaceName, functionName, args);
        return requestWithJSON(namespaceName, functionName, () => {
            const items = encodeStorageItems(args[args.length - 1], namespaceName, functionName, isChrome);
            // Chromium skips undefined defaults, even for an existing key. A default object still
            // selects the key, even if its toJSON() would return undefined.
            if (isChrome && functionName === "get") args[0] = ObjectKeys(items);
            args[args.length - 1] = items;
            return serialize(args);
        });
    }

    function buildStorage(isChrome) {
        const storage = { onChanged: onStorageChanged.event };
        for (let i = 0; i < storageAreaNames.length; ++i) {
            const areaName = storageAreaNames[i];
            // Firefox stores structured clones locally and in memory. Sync and the Chrome API take JSON.
            const hubFunction = hubFunctions(`storage.${areaName}`, (namespace, name, args) =>
                storageRequest(namespace, name, args, isChrome)
            );
            const storageFunction = (name, count, normalize, result) =>
                hubFunction(name, atMostArguments(`storage.StorageArea.${name}`, count, normalize), result);
            const area = {
                get: storageFunction("get", 1, args => storageKeys("get", args), decodeStorageItems),
                getBytesInUse: storageFunction("getBytesInUse", 1, args => storageKeys("getBytesInUse", args)),
                getKeys: storageFunction("getKeys", 0),
                set: storageFunction("set", 1, normalizeStorageSetArguments),
                remove: storageFunction("remove", 1, args => storageKeys("remove", args)),
                clear: storageFunction("clear", 0),
                // https://developer.chrome.com/docs/extensions/reference/api/storage#method-StorageArea-setAccessLevel
                // NB: The Hub keeps the level, and refuses the calls of content scripts to an area that is not open to
                //     them, and the call of a content script to set the level.
                setAccessLevel: storageFunction(
                    "setAccessLevel",
                    1,
                    args => {
                        const options = queryObject(
                            args,
                            "storage.StorageArea.setAccessLevel",
                            ["accessLevel"],
                            "accessOptions"
                        );
                        const level = { __proto__: null, ...options }.accessLevel;
                        if (!call(ArrayPrototypeIncludes, schemaEnums.storage.AccessLevel, level))
                            throw new TypeErrorConstructor(`${level} is not an access level`);
                        return [{ accessLevel: level }];
                    },
                    nothing
                ),
                onChanged: call(MapPrototypeGet, onStorageAreaChanged, areaName).event,
            };
            const constants = ObjectEntries(bootstrap.storage[areaName]);
            for (let j = 0; j < constants.length; ++j) area[constants[j][0]] = constants[j][1];
            storage[areaName] = area;
        }
        storage.managed = buildManagedStorage(isChrome);
        return storage;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getMessage
    function getMessage(messageName, substitutions, options) {
        if (typeof messageName !== "string" || arguments.length > 3)
            throw new TypeErrorConstructor("Incorrect argument types for i18n.getMessage.");
        let escapeLt;
        if (options != null) {
            queryObject([options], "i18n.getMessage", ["escapeLt"], "options");
            escapeLt = options.escapeLt;
            if (escapeLt != null && typeof escapeLt !== "boolean")
                throw new TypeErrorConstructor("escapeLt is not a boolean");
        }
        const name = call(StringPrototypeToLowerCase, messageName);
        const message = call(MapPrototypeGet, messages, name);
        if (message === undefined) return "";
        let list = [];
        if (ArrayIsArray(substitutions)) list = substitutions;
        else if (substitutions !== undefined && substitutions !== null) list = [substitutions];
        // NB: "$" and a number is the substitution with that number, from 1, and "$" before more of them stands for
        //     those. The page can change the built-ins of regular expressions, so this reads the message itself.
        let result = "";
        let i = 0;
        while (i < message.length) {
            if (message[i] !== "$" || i + 1 === message.length) {
                // Chrome's escapeLt applies to the message itself, leaving substitutions untouched.
                result += escapeLt && message[i] === "<" ? "&lt;" : message[i];
                ++i;
                continue;
            }
            let end = i + 1;
            if (message[end] === "$") {
                while (end < message.length && message[end] === "$") result += message[end++];
            } else if (message[end] >= "1" && message[end] <= "9") {
                let index = 0;
                while (end < message.length && message[end] >= "0" && message[end] <= "9")
                    index = index * 10 + (message[end++] - 0);
                if (index <= list.length && index - 1 in list) result += StringConstructor(list[index - 1]);
            } else {
                result += "$";
            }
            i = end;
        }
        return result;
    }

    // The Hub updates this list when an optional API permission is granted or removed.
    function hasPermission(name) {
        const permissions = bootstrap.permissions.api;
        for (let i = 0; i < permissions.length; ++i) {
            if (permissions[i] === name) return true;
        }
        return false;
    }

    // The types with an enum of the namespaces, as the schemas of the other browser define them, each a list of its
    // values. A namespace that the extension has gets an object per type, with each value under its name in upper case.
    // A value that is an array holds only for that manifest version. Values the browser does not support are listed too,
    // as the other browser lists them.
    const schemaEnums = {
        bookmarks: {
            BookmarkTreeNodeUnmodifiable: ["managed"],
            BookmarkTreeNodeType: ["bookmark", "folder", "separator"],
        },
        browserSettings: {
            ImageAnimationBehavior: ["normal", "none", "once"],
            ContextMenuMouseEvent: ["mouseup", "mousedown"],
            ColorManagementMode: ["off", "full", "tagged_only"],
        },
        cookies: {
            SameSiteStatus: ["unspecified", "no_restriction", "lax", "strict"],
            OnChangedCause: ["evicted", "expired", "explicit", "expired_overwrite", "overwrite"],
        },
        declarativeNetRequest: {
            ResourceType: [
                "main_frame",
                "sub_frame",
                "stylesheet",
                "script",
                "image",
                "object",
                "object_subrequest",
                "xmlhttprequest",
                "xslt",
                "ping",
                "beacon",
                "xml_dtd",
                "font",
                "media",
                "websocket",
                "csp_report",
                "imageset",
                "web_manifest",
                "speculative",
                "json",
                "other",
            ],
            UnsupportedRegexReason: ["syntaxError", "memoryLimitExceeded"],
        },
        downloads: {
            FilenameConflictAction: ["uniquify", "overwrite", "prompt"],
            InterruptReason: [
                "FILE_FAILED",
                "FILE_ACCESS_DENIED",
                "FILE_NO_SPACE",
                "FILE_NAME_TOO_LONG",
                "FILE_TOO_LARGE",
                "FILE_VIRUS_INFECTED",
                "FILE_TRANSIENT_ERROR",
                "FILE_BLOCKED",
                "FILE_SECURITY_CHECK_FAILED",
                "FILE_TOO_SHORT",
                "NETWORK_FAILED",
                "NETWORK_TIMEOUT",
                "NETWORK_DISCONNECTED",
                "NETWORK_SERVER_DOWN",
                "NETWORK_INVALID_REQUEST",
                "SERVER_FAILED",
                "SERVER_NO_RANGE",
                "SERVER_BAD_CONTENT",
                "SERVER_UNAUTHORIZED",
                "SERVER_CERT_PROBLEM",
                "SERVER_FORBIDDEN",
                "USER_CANCELED",
                "USER_SHUTDOWN",
                "CRASH",
            ],
            DangerType: ["file", "url", "content", "uncommon", "host", "unwanted", "safe", "accepted"],
            State: ["in_progress", "interrupted", "complete"],
        },
        extension: {
            ViewType: ["tab", "popup", "sidebar"],
        },
        extensionTypes: {
            ImageFormat: ["jpeg", "png"],
            RunAt: ["document_start", "document_end", "document_idle"],
            ExecutionWorld: ["ISOLATED", "MAIN"],
            CSSOrigin: ["user", "author"],
        },
        history: {
            TransitionType: [
                "link",
                "typed",
                "auto_bookmark",
                "auto_subframe",
                "manual_subframe",
                "generated",
                "auto_toplevel",
                "form_submit",
                "reload",
                "keyword",
                "keyword_generated",
            ],
        },
        idle: {
            IdleState: ["active", "idle"],
        },
        management: {
            ExtensionDisabledReason: ["unknown", "permissions_increase"],
            ExtensionType: ["extension", "theme"],
            ExtensionInstallType: ["development", "normal", "sideload", "admin", "other"],
        },
        menus: {
            ContextType: [
                "all",
                "page",
                "frame",
                "selection",
                "link",
                "editable",
                "password",
                "image",
                "video",
                "audio",
                "launcher",
                "bookmark",
                "page_action",
                "tab",
                "tools_menu",
                ["browser_action", 2],
                ["action", 3],
            ],
            ItemType: ["normal", "checkbox", "radio", "separator"],
        },
        notifications: {
            TemplateType: ["basic", "image", "list", "progress"],
            PermissionLevel: ["granted", "denied"],
        },
        omnibox: {
            DescriptionStyleType: ["url", "match", "dim"],
            OnInputEnteredDisposition: ["currentTab", "newForegroundTab", "newBackgroundTab"],
        },
        "privacy.network": {
            IPHandlingPolicy: [
                "default",
                "default_public_and_private_interfaces",
                "default_public_interface_only",
                "disable_non_proxied_udp",
                "proxy_only",
            ],
            HTTPSOnlyModeOption: ["always", "private_browsing", "never"],
        },
        "privacy.websites": {
            TrackingProtectionModeOption: ["always", "never", "private_browsing"],
        },
        publicSuffix: {
            DomainEncoding: ["punycode", "display"],
        },
        runtime: {
            ContextType: ["BACKGROUND", "POPUP", "SIDE_PANEL", "TAB"],
            PlatformOs: ["mac", "win", "android", "cros", "linux", "openbsd"],
            PlatformArch: ["arm", "arm64", "ppc64", "riscv64", "s390x", "sparc64", "x86-32", "x86-64", "noarch"],
            RequestUpdateCheckStatus: ["throttled", "no_update", "update_available"],
            OnInstalledReason: ["install", "update", "browser_update"],
            OnRestartRequiredReason: ["app_update", "os_update", "periodic"],
            OnPerformanceWarningCategory: ["content_script"],
            OnPerformanceWarningSeverity: ["low", "medium", "high"],
        },
        scripting: {
            ExecutionWorld: ["ISOLATED", "MAIN"],
        },
        search: {
            Disposition: ["CURRENT_TAB", "NEW_TAB", "NEW_WINDOW"],
        },
        storage: {
            AccessLevel: ["TRUSTED_AND_UNTRUSTED_CONTEXTS", "TRUSTED_CONTEXTS"],
        },
        tabGroups: {
            Color: ["blue", "cyan", "grey", "green", "orange", "pink", "purple", "red", "yellow"],
        },
        tabs: {
            MutedInfoReason: ["user", "capture", "extension"],
            ZoomSettingsMode: ["automatic", "manual", "disabled"],
            ZoomSettingsScope: ["per-origin", "per-tab"],
            TabStatus: ["loading", "complete"],
            WindowType: ["normal", "popup", "panel", "app", "devtools"],
            UpdatePropertyName: [
                "attention",
                "audible",
                "autoDiscardable",
                "discarded",
                "favIconUrl",
                "groupId",
                "hidden",
                "isArticle",
                "mutedInfo",
                "pinned",
                "sharingState",
                "splitViewId",
                "status",
                "title",
                "url",
            ],
        },
        userScripts: {
            ExecutionWorld: [
                ["MAIN", 3],
                ["USER_SCRIPT", 3],
            ],
        },
        webNavigation: {
            TransitionType: [
                "link",
                "typed",
                "auto_bookmark",
                "auto_subframe",
                "manual_subframe",
                "generated",
                "start_page",
                "form_submit",
                "reload",
                "keyword",
                "keyword_generated",
            ],
            TransitionQualifier: ["client_redirect", "server_redirect", "forward_back", "from_address_bar"],
        },
        webRequest: {
            ResourceType: [
                "main_frame",
                "sub_frame",
                "stylesheet",
                "script",
                "image",
                "object",
                "xmlhttprequest",
                "xslt",
                "ping",
                "beacon",
                "xml_dtd",
                "font",
                "media",
                "websocket",
                "csp_report",
                "imageset",
                "web_manifest",
                "speculative",
                "json",
                "other",
            ],
            OnBeforeRequestOptions: ["blocking", "requestBody"],
            OnBeforeSendHeadersOptions: ["requestHeaders", "blocking"],
            OnSendHeadersOptions: ["requestHeaders"],
            OnHeadersReceivedOptions: ["blocking", "responseHeaders"],
            OnAuthRequiredOptions: ["responseHeaders", "blocking", "asyncBlocking"],
            OnResponseStartedOptions: ["responseHeaders"],
            OnBeforeRedirectOptions: ["responseHeaders"],
            OnCompletedOptions: ["responseHeaders"],
            CertificateTransparencyStatus: [
                "not_applicable",
                "policy_compliant",
                "policy_not_enough_scts",
                "policy_not_diverse_scts",
            ],
            TransportWeaknessReasons: ["cipher"],
            UrlClassificationFlags: [
                "fingerprinting",
                "fingerprinting_content",
                "cryptomining",
                "cryptomining_content",
                "emailtracking",
                "emailtracking_content",
                "tracking",
                "tracking_ad",
                "tracking_analytics",
                "tracking_social",
                "tracking_content",
                "any_basic_tracking",
                "any_strict_tracking",
                "any_social_tracking",
                "consentmanager",
                "antifraud",
            ],
        },
        windows: {
            WindowType: ["normal", "popup", "panel", "app", "devtools"],
            WindowState: ["normal", "minimized", "maximized", "fullscreen", "docked"],
            CreateType: ["normal", "popup", "panel", "detached_panel"],
        },
    };
    schemaEnums.contextMenus = schemaEnums.menus;

    // NB: The enums that the schemas give content scripts too.
    const contentScriptEnumNames = {
        __proto__: null,
        runtime: [
            "PlatformOs",
            "PlatformArch",
            "RequestUpdateCheckStatus",
            "OnInstalledReason",
            "OnRestartRequiredReason",
        ],
        storage: ["AccessLevel"],
    };

    function addSchemaEnums(api, isContentScript) {
        const namespaces = ObjectKeys(schemaEnums);
        for (let i = 0; i < namespaces.length; ++i) {
            const path = call(StringPrototypeSplit, namespaces[i], ".");
            let target = api;
            for (let j = 0; j < path.length && target !== undefined; ++j) target = target[path[j]];
            if (target === undefined) continue;
            const types = schemaEnums[namespaces[i]];
            const typeNames = isContentScript ? (contentScriptEnumNames[namespaces[i]] ?? []) : ObjectKeys(types);
            for (let j = 0; j < typeNames.length; ++j) {
                const object = {};
                const values = types[typeNames[j]];
                for (let k = 0; k < values.length; ++k) {
                    let value = values[k];
                    if (ArrayIsArray(value)) {
                        if (value[1] !== bootstrap.manifest.manifest_version) continue;
                        value = value[0];
                    }
                    object[call(StringPrototypeToUpperCase, value)] = value;
                }
                target[typeNames[j]] = ObjectFreeze(object);
            }
        }
    }

    const windowIdCurrent = -2;

    // The namespaces of extension pages that the browser has no feature for yet. Their functions do nothing and settle
    // at once with what the browser would answer when it has nothing to show, and their events never fire, so that an
    // extension that uses them goes on. Each has only the members that the browsers have, and only with the
    // permission or the key of the manifest that it needs.
    function addStubs(api, isChrome) {
        const manifest = bootstrap.manifest;

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contextualIdentities
        // Neither the default nor the private cookie store is a container. Extensions such as Sidebery
        // and Simple Tab Groups enumerate containers even when there are none.
        if (hasPermission("contextualIdentities")) {
            const missingIdentity = stubFunction(isChrome, args => {
                throw new ErrorConstructor(`Invalid contextual identity: ${args[0]}`);
            });
            api.contextualIdentities = {
                query: stubFunction(isChrome, args => {
                    const { name } = queryObject(args, "contextualIdentities.query", ["name"], "details");
                    if (name != null && typeof name !== "string")
                        throw new TypeErrorConstructor("The name is not a string");
                    return [];
                }),
                // No containers means there are no colors or icons to offer in a container editor.
                getSupportedColors: stubFunction(
                    isChrome,
                    atMostArguments("contextualIdentities.getSupportedColors", 0, () => [])
                ),
                getSupportedIcons: stubFunction(
                    isChrome,
                    atMostArguments("contextualIdentities.getSupportedIcons", 0, () => [])
                ),
                get: missingIdentity,
                update: missingIdentity,
                remove: missingIdentity,
                create: stubFunction(isChrome, () => {
                    throw new ErrorConstructor("Contextual identities are currently disabled");
                }),
                onCreated: makeEvent().event,
                onUpdated: makeEvent().event,
                onRemoved: makeEvent().event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabGroups
        // Every tab has TAB_GROUP_ID_NONE. Tree Style Tab subscribes to group events even when
        // there are no groups.
        if (hasPermission("tabGroups")) {
            const missingGroup = stubFunction(takesCallbacks, args => {
                const id = args[0];
                if (!NumberIsInteger(id) || id < 0)
                    throw new TypeErrorConstructor("The group ID is not a non-negative integer");
                throw new ErrorConstructor(`No group with id: ${id}`);
            });
            api.tabGroups = {
                TAB_GROUP_ID_NONE: -1,
                query: stubFunction(takesCallbacks, args => {
                    const { color, collapsed, title, windowId } = queryObject(args, "tabGroups.query", [
                        "color",
                        "collapsed",
                        "title",
                        "windowId",
                    ]);
                    if (color != null && !call(ArrayPrototypeIncludes, schemaEnums.tabGroups.Color, color))
                        throw new TypeErrorConstructor(`${color} is not a tab group color`);
                    if (collapsed != null && typeof collapsed !== "boolean")
                        throw new TypeErrorConstructor("collapsed is not a boolean");
                    if (title != null && typeof title !== "string")
                        throw new TypeErrorConstructor("The title is not a string");
                    if (windowId != null && (!NumberIsInteger(windowId) || windowId < windowIdCurrent))
                        throw new TypeErrorConstructor("Invalid window ID");
                    return [];
                }),
                get: missingGroup,
                move: missingGroup,
                update: missingGroup,
                onCreated: makeEvent().event,
                onMoved: makeEvent().event,
                onRemoved: makeEvent().event,
                onUpdated: makeEvent().event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/omnibox
        const keyword = manifest.omnibox?.keyword;
        if (typeof keyword === "string" && keyword.length > 0) {
            api.omnibox = {
                setDefaultSuggestion(...args) {
                    const suggestion = queryObject(args, "omnibox.setDefaultSuggestion", ["description"], "suggestion");
                    const description = suggestion?.description;
                    if (typeof description !== "string" || description.length === 0)
                        throw new TypeErrorConstructor("The suggestion needs a non-empty description");
                    call(
                        PromisePrototypeThen,
                        request("omnibox", "setDefaultSuggestion", [description]),
                        undefined,
                        error => call(consoleError, console, `omnibox.setDefaultSuggestion(): ${errorMessage(error)}`)
                    );
                },
                onInputStarted: onOmniboxInputStarted.event,
                onInputChanged: onOmniboxInputChanged.event,
                onInputEntered: onOmniboxInputEntered.event,
                onInputCancelled: onOmniboxInputCancelled.event,
                onDeleteSuggestion: onDeleteSuggestion.event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/notifications
        if (hasPermission("notifications")) {
            api.notifications = {
                create: notificationFunction("create", 2, args => (args.length === 1 ? [null, args[0]] : args)),
                update: notificationFunction("update", 2),
                clear: notificationFunction("clear", 1),
                getAll: notificationFunction("getAll", 0),
                // The notifications permission controls delivery. A saved function can outlive that grant.
                getPermissionLevel: stubFunction(
                    takesCallbacks,
                    atMostArguments("notifications.getPermissionLevel", 0, () =>
                        hasPermission("notifications") ? "granted" : "denied"
                    )
                ),
                onClicked: onNotificationClicked.event,
                onButtonClicked: makeEvent().event,
                onClosed: onNotificationClosed.event,
                onShown: onNotificationShown.event,
                // NB: There are no separate settings for extension notifications.
                onPermissionLevelChanged: makeEvent().event,
                onShowSettings: makeEvent().event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus
        // NB: Both names are one API, whose items the Hub keeps.
        const menuNames = ["menus", "contextMenus"];
        for (let i = 0; i < menuNames.length; ++i) {
            if (hasPermission(menuNames[i]) || (menuNames[i] === "contextMenus" && hasPermission("menus")))
                api[menuNames[i]] = buildMenus(isChrome);
        }
        if (api.menus && hasPermission("menus.overrideContext")) api.menus.overrideContext = overrideMenuContext;

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/commands
        if (manifest.commands !== null && typeof manifest.commands === "object") {
            const invoke = hubFunctions("commands");
            const checkedCall = checkedCalls("commands");
            const command = (name, count, normalize, result, takesCallback) =>
                checkedCall(
                    name,
                    count,
                    takesCallback,
                    invoke(
                        name,
                        atMostArguments(`commands.${name}`, count, normalize, takesCallback),
                        result,
                        takesCallback
                    )
                );
            function updateArguments(args) {
                const { name, description, shortcut } = queryObject(
                    args,
                    "commands.update",
                    ["name", "description", "shortcut"],
                    "detail"
                );
                if (typeof name !== "string") throw new TypeErrorConstructor("Expected a string for name");
                if (description != null && typeof description !== "string")
                    throw new TypeErrorConstructor("Expected a string for description");
                if (shortcut != null && typeof shortcut !== "string")
                    throw new TypeErrorConstructor("Expected a string for shortcut");
                // Null leaves an optional field unchanged. An empty shortcut removes the binding.
                return [{ name, description: description ?? undefined, shortcut: shortcut ?? undefined }];
            }
            function resetArguments(args) {
                if (typeof args[0] !== "string") throw new TypeErrorConstructor("Expected a string for name");
                return args;
            }
            api.commands = {
                getAll: command("getAll", 0, null, null, true),
                update: command("update", 1, updateArguments, nothing, isChrome),
                reset: command("reset", 1, resetArguments, nothing, isChrome),
                openShortcutSettings: command("openShortcutSettings", 0, null, nothing, isChrome),
                onCommand: onCommand.event,
                onChanged: onCommandChanged.event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/idle
        if (hasPermission("idle")) {
            function detectionInterval(method, args) {
                atMostArguments(`idle.${method}`, 1, null, method === "queryState")(args);
                const seconds = args[0];
                if (!NumberIsSafeInteger(seconds) || seconds < 15 || (isChrome && seconds > 0x7fffffff))
                    throw new TypeErrorConstructor(`Invalid detection interval for idle.${method}.`);
                return seconds;
            }
            api.idle = {
                queryState: hubFunctions("idle")("queryState", args => [detectionInterval("queryState", args)]),
                setDetectionInterval(...args) {
                    const seconds = detectionInterval("setDetectionInterval", args);
                    call(PromisePrototypeThen, request("idle", "setDetectionInterval", [seconds]), undefined, error =>
                        call(consoleError, console, `idle.setDetectionInterval(): ${errorMessage(error)}`)
                    );
                },
                onStateChanged: call(MapPrototypeGet, hubEvents, "idle.onStateChanged").event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/management
        // NB: The Hub tells of the extensions that the browser has.
        const managementFunction = hubFunctions("management");
        api.management = {
            getSelf: managementFunction("getSelf", atMostArguments("management.getSelf", 0)),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/management/uninstallSelf
            // NB: The browser lets no extension remove itself, and answers as the other browser does for an extension
            //     that it may not remove.
            uninstallSelf: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor("The add-on cannot be uninstalled");
            }),
        };
        if (hasPermission("management")) {
            api.management.getAll = managementFunction("getAll", atMostArguments("management.getAll", 0));
            api.management.get = managementFunction(
                "get",
                atMostArguments("management.get", 1, args => {
                    if (typeof args[0] !== "string") throw new TypeErrorConstructor("The ID is not a string");
                    return args;
                })
            );
            // NB: An extension cannot turn other extensions on or off.
            api.management.setEnabled = notSupported(takesCallbacks, "management.setEnabled");
            api.management.onInstalled = onManagementInstalled.event;
            api.management.onUninstalled = isChrome
                ? onChromeManagementUninstalled.event
                : onManagementUninstalled.event;
            api.management.onEnabled = onManagementEnabled.event;
            api.management.onDisabled = onManagementDisabled.event;
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/privacy
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserSettings
        // NB: The Hub tells what each setting is, and decides which an extension may set.
        const settingNamespaces = ObjectEntries(bootstrap.settings);
        for (let i = 0; i < settingNamespaces.length; ++i) {
            const namespaceName = settingNamespaces[i][0];
            const settingFunction = hubFunctions(namespaceName);
            const settings = {};
            const names = settingNamespaces[i][1];
            for (let j = 0; j < names.length; ++j) {
                const operation = (name, keys) => settingFunction(name, settingArguments(names[j], name, keys));
                const key = namespaceName + "." + names[j];
                let onChange = call(MapPrototypeGet, settingChangeEvents, key);
                if (onChange === undefined) {
                    onChange = makeEvent();
                    call(MapPrototypeSet, settingChangeEvents, key, onChange);
                }
                settings[names[j]] = {
                    get: operation("get", ["incognito"]),
                    set: operation("set", ["scope", "value"]),
                    clear: operation("clear", ["scope"]),
                    onChange: onChange.event,
                };
            }
            const path = call(StringPrototypeSplit, namespaceName, ".");
            let parent = api;
            for (let j = 0; j < path.length - 1; ++j) {
                if (parent[path[j]] === undefined) parent[path[j]] = {};
                parent = parent[path[j]];
            }
            // NB: The Hub names a namespace before those inside it.
            // NB: The proxy API has events next to its setting.
            const namespace = parent[path[path.length - 1]];
            if (namespace === undefined) parent[path[path.length - 1]] = settings;
            else for (let j = 0; j < names.length; ++j) namespace[names[j]] = settings[names[j]];
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/overrideContext
    // The choice is synchronous and belongs to the contextmenu event being dispatched.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/getTargetElement
    function getTargetElement(...args) {
        if (args.length !== 1 || !NumberIsInteger(args[0]))
            throw new TypeErrorConstructor("Incorrect argument types for menus.getTargetElement.");
        return getMenuTargetElement(args[0]);
    }

    function overrideMenuContext(...args) {
        const { context, showDefaults, tabId, bookmarkId } = queryObject(
            args,
            "menus.overrideContext",
            ["context", "showDefaults", "tabId", "bookmarkId"],
            "contextOptions"
        );
        if (showDefaults != null && typeof showDefaults !== "boolean")
            throw new TypeErrorConstructor("showDefaults must be a boolean");
        if (context != null && context !== "tab" && context !== "bookmark")
            throw new TypeErrorConstructor("Unknown menu context");
        if (context != null && showDefaults)
            throw new ErrorConstructor(`Property "showDefaults" cannot be used with context "${context}"`);
        if (tabId != null && (!NumberIsInteger(tabId) || tabId < 0))
            throw new TypeErrorConstructor("tabId must be a non-negative integer");
        if (bookmarkId != null && (typeof bookmarkId !== "string" || bookmarkId === ""))
            throw new TypeErrorConstructor("bookmarkId must be a non-empty string");
        if (context === "tab") {
            if (!tabId) throw new ErrorConstructor('Property "tabId" is required for context "tab"');
            if (!hasPermission("tabs")) throw new ErrorConstructor('The "tab" context requires the "tabs" permission.');
        } else if (tabId) throw new ErrorConstructor('Property "tabId" can only be used with context "tab"');
        if (context === "bookmark") {
            if (!bookmarkId) throw new ErrorConstructor('Property "bookmarkId" is required for context "bookmark"');
            if (!hasPermission("bookmarks"))
                throw new ErrorConstructor('The "bookmark" context requires the "bookmarks" permission.');
        } else if (bookmarkId)
            throw new ErrorConstructor('Property "bookmarkId" can only be used with context "bookmark"');
        overrideContextMenu(JSONStringify({ context, showDefaults, tabId, bookmarkId }));
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus
    // Menu icons are paths keyed by positive integer sizes. Validate the original values
    // before JSON drops a key with an undefined path.
    function menuIconPaths(icons) {
        if (!isPlainObject(icons)) throw new TypeErrorConstructor("The menu icons must be an object");
        const symbols = ObjectGetOwnPropertySymbols(icons);
        for (let i = 0; i < symbols.length; ++i) {
            if (ObjectGetOwnPropertyDescriptor(icons, symbols[i]).enumerable)
                throw new TypeErrorConstructor("Invalid menu icon size");
        }
        const paths = ObjectCreate(null);
        const entries = ObjectEntries(icons);
        for (let i = 0; i < entries.length; ++i) {
            const size = entries[i][0];
            const path = entries[i][1];
            if (!call(RegExpPrototypeExec, /^[1-9]\d*$/, size) || typeof path !== "string")
                throw new TypeErrorConstructor("Invalid menu icon size or path");
            paths[size] = path;
        }
        return paths;
    }

    function buildMenus(isChrome) {
        const menusFunction = hubFunctions("menus");
        // Menu items can outlive a nonpersistent background page. They need explicit IDs and an
        // onClicked listener. Manifest V3 requires this even without a background page.
        const nonPersistent =
            bootstrap.manifest.manifest_version !== 2 || bootstrap.manifest.background?.persistent === false;
        const updateKeys = [
            "type",
            "icons",
            "title",
            "checked",
            "contexts",
            "viewTypes",
            "visible",
            "onclick",
            "parentId",
            "documentUrlPatterns",
            "targetUrlPatterns",
            "enabled",
        ];
        const createKeys = [...updateKeys, "id", "command"];
        // A copy of the properties of an item without its onclick, which the page keeps itself, and with the ID that the
        // page chose for an item without one.
        const propertiesOf = (method, properties, onclickOf) => {
            const keys = method === "create" ? createKeys : updateKeys;
            const copy = {
                __proto__: null,
                ...queryObject([properties], `menus.${method}`, keys, `${method}Properties`),
            };
            if (copy.icons != null) copy.icons = menuIconPaths(copy.icons);
            const onclick = copy.onclick;
            if (onclick !== undefined && onclick !== null) {
                if (typeof onclick !== "function") throw new TypeErrorConstructor("onclick is not a function");
                if (nonPersistent)
                    throw new ErrorConstructor(
                        `Property "onclick" cannot be used in menus.${method}, replace with an "onClicked" event listener.`
                    );
            }
            onclickOf(onclick);
            // NB: The Hub notes which page gave the onclick, or cleared it with null.
            if (onclick !== undefined) copy.onclick = typeof onclick === "function";
            return copy;
        };
        // NB: The Hub answers requests in their order, so the onclick of an item is set and deleted in that order, and
        //     only for requests that succeed.
        const setOnclick = (id, onclick) => {
            if (typeof onclick === "function") call(MapPrototypeSet, menuItemOnclicks, id, onclick);
            else call(MapPrototypeDelete, menuItemOnclicks, id);
        };
        const updateMenu = promiseFunction(
            takesCallbacks,
            atMostArguments("menus.update", 2, args => {
                let onclick;
                const properties = propertiesOf("update", args[1], value => (onclick = value));
                return call(PromisePrototypeThen, request("menus", "update", [args[0], properties]), () => {
                    if (onclick !== undefined) setOnclick(args[0], onclick);
                });
            })
        );
        return {
            ACTION_MENU_TOP_LEVEL_LIMIT: 6,
            // NB: create() returns the ID of the item, and calls its callback once the Hub made the item.
            create(createProperties, callback) {
                if (arguments.length > 2 || (callback != null && typeof callback !== "function"))
                    throw new TypeErrorConstructor("Incorrect argument types for menus.create.");
                let onclick;
                const properties = propertiesOf("create", createProperties, value => (onclick = value));
                // Extensions can refer to an automatically assigned numeric ID, but can only supply a string.
                if (properties.id != null && typeof properties.id !== "string")
                    throw new TypeErrorConstructor("The ID of a menu item must be a string");
                if (properties.command != null && typeof properties.command !== "string")
                    throw new TypeErrorConstructor("The command of a menu item must be a string");
                let created;
                if (properties.id === undefined || properties.id === null) {
                    if (nonPersistent)
                        created = new PromiseConstructor((resolve, reject) =>
                            reject(
                                new ErrorConstructor(
                                    "menus.create requires an id for non-persistent background scripts."
                                )
                            )
                        );
                    else properties.id = nextMenuItemId();
                }
                const id = properties.id;
                if (created === undefined) created = request("menus", "create", [properties]);
                call(
                    PromisePrototypeThen,
                    created,
                    () => {
                        setOnclick(id, onclick);
                        if (typeof callback === "function") callWithLastError(callback, null, []);
                    },
                    error => {
                        if (typeof callback === "function") callWithLastError(callback, error, []);
                        else call(consoleError, console, `menus.create(): ${errorMessage(error)}`);
                    }
                );
                return id;
            },
            update(...args) {
                if (args.length > 3) throw new TypeErrorConstructor("Incorrect argument types for menus.update.");
                return ReflectApply(updateMenu, undefined, args);
            },
            // NB: The Hub answers with the IDs of the items that it removed, the item and those under it.
            remove: menusFunction("remove", atMostArguments("menus.remove", 1, firstArgument), removed => {
                for (let i = 0; i < removed.length; ++i) call(MapPrototypeDelete, menuItemOnclicks, removed[i]);
            }),
            removeAll: menusFunction("removeAll", atMostArguments("menus.removeAll", 0), () => {
                menuItemOnclicks = new MapConstructor();
            }),
            refresh: menusFunction("refresh", atMostArguments("menus.refresh", 0), nothing, isChrome),
            getTargetElement,
            onShown: onMenuShown.event,
            onHidden: onMenuHidden.event,
            onClicked: onMenuClicked.event,
        };
    }

    function buildAPI(isChrome, previousNames = []) {
        if (bootstrap.userScriptWorld && !bootstrap.userScriptWorld.messaging) return { runtime: { id: bootstrap.id } };
        const runtimeFunction = hubFunctions("runtime");
        const tabsFunction = hubFunctions("tabs");
        const windowsFunction = hubFunctions("windows");
        const permissionsFunction = hubFunctions("permissions");
        const messaging = {
            id: bootstrap.id,
            sendMessage: messageFunction("runtime", takesCallbacks, normalizeSendMessageArguments),
            onMessage: onMessage.event,
            connect: (...args) => connectToExtension(args, isChrome),
            onConnect: onConnect.event,
        };
        const lastErrorDescriptor = {
            get() {
                lastErrorWasChecked = true;
                return lastError === null ? undefined : lastError;
            },
            enumerable: true,
            configurable: true,
        };
        if (bootstrap.userScriptWorld) {
            ObjectDefineProperty(messaging, "lastError", lastErrorDescriptor);
            return { runtime: messaging };
        }
        const runtime = {
            ...messaging,
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getURL
            // INTEROP: The path goes after the base of the extension's URLs, less one leading "/". It never replaces
            //          the base, so that even an absolute URL gives a URL of the extension.
            getURL(path) {
                if (arguments.length !== 1)
                    throw new TypeErrorConstructor("Incorrect argument types for runtime.getURL.");
                if (typeof path !== "string") throw new TypeErrorConstructor("The path is not a string");
                // Firefox accepts the extension's own URLs, such as those returned by getManifest(), as is.
                if (call(StringPrototypeStartsWith, path, bootstrap.baseURL)) return path;
                if (call(StringPrototypeStartsWith, path, "/")) path = call(StringPrototypeSlice, path, 1);
                return new URLConstructor(bootstrap.baseURL + path).href;
            },
            getManifest: synchronousGetter("runtime.getManifest", () => JSONParse(manifestJSON)),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getVersion
            getVersion: synchronousGetter("runtime.getVersion", () => bootstrap.manifest.version),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getFrameId
            getFrameId(target) {
                if (arguments.length !== 1)
                    throw new TypeErrorConstructor("Incorrect argument types for runtime.getFrameId.");
                return targetId(target, false);
            },
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getDocumentId
            getDocumentId(target) {
                if (arguments.length !== 1)
                    throw new TypeErrorConstructor("Incorrect argument types for runtime.getDocumentId.");
                return targetId(target, true);
            },
        };
        if (!isContentScript) {
            runtime.getPlatformInfo = runtimeFunction("getPlatformInfo", args => args);
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/openOptionsPage
            runtime.openOptionsPage = runtimeFunction("openOptionsPage", atMostArguments("runtime.openOptionsPage", 0));
            runtime.getContexts = stubFunction(takesCallbacks, atMostArguments("runtime.getContexts", 1, getContexts));
            runtime.onInstalled = onInstalled.event;
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onStartup
            runtime.onStartup = onStartup.event;
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onUpdateAvailable
            // NB: The browser does not update extensions, so this never fires.
            runtime.onUpdateAvailable = makeEvent().event;
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime#events
            // NB: These never fire: the background page runs from the load of the extension until it unloads, nothing
            //     restarts or updates the browser for an extension, and no other extension or website can message
            //     this one.
            const inertRuntimeEvents = [
                "onSuspend",
                "onSuspendCanceled",
                "onRestartRequired",
                "onBrowserUpdateAvailable",
                "onPerformanceWarning",
                "onMessageExternal",
                "onConnectExternal",
            ];
            for (let i = 0; i < inertRuntimeEvents.length; ++i) runtime[inertRuntimeEvents[i]] = makeEvent().event;
            runtime.reload = function () {
                if (arguments.length !== 0)
                    throw new TypeErrorConstructor("Incorrect argument types for runtime.reload.");
                requestWithoutAnswer("reload", "[]");
            };
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/setUninstallURL
            // NB: The Hub checks the URL, and opens it once the user removes the extension.
            // NB: The type is checked here, as serializing an object could turn it into a string. Lone surrogates become
            //     U+FFFD, as URL parsing does.
            runtime.setUninstallURL = promiseFunction(
                takesCallbacks,
                atMostArguments("runtime.setUninstallURL", 1, args => {
                    const url = args[0] ?? "";
                    if (typeof url !== "string")
                        return new PromiseConstructor((_, reject) =>
                            reject(new TypeErrorConstructor("The URL is not a string"))
                        );
                    return call(
                        PromisePrototypeThen,
                        request("runtime", "setUninstallURL", [call(StringPrototypeToWellFormed, url)]),
                        nothing
                    );
                })
            );
            if (bootstrap.nativeMessaging === true) {
                runtime.connectNative = name => connectNative(name, isChrome);
                runtime.sendNativeMessage = promiseFunction(takesCallbacks, args => sendNativeMessage(args, isChrome));
                // NB: This never fires, as only an extension starts a native application.
                runtime.onConnectNative = makeEvent().event;
            }
        }
        ObjectDefineProperty(runtime, "lastError", lastErrorDescriptor);
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extension
        const extension = { inIncognitoContext: bootstrap.incognito === true };
        if (bootstrap.manifest.manifest_version === 2) {
            extension.getURL = runtime.getURL;
            // NB: These never fire, as no extension.sendRequest() reaches the extension.
            extension.onRequest = makeEvent().event;
            extension.onRequestExternal = makeEvent().event;
            ObjectDefineProperty(extension, "lastError", lastErrorDescriptor);
        }
        if (!isContentScript) {
            extension.getViews = getViews;
            extension.getBackgroundPage = synchronousGetter("extension.getBackgroundPage", getBackgroundPage);
            // NB: The browser runs no extension on files.
            const privateBrowsingAllowed = bootstrap.privateBrowsingAllowed === true;
            extension.isAllowedIncognitoAccess = asynchronousGetter(
                "extension.isAllowedIncognitoAccess",
                () => privateBrowsingAllowed
            );
            extension.isAllowedFileSchemeAccess = asynchronousGetter(
                "extension.isAllowedFileSchemeAccess",
                () => false
            );
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getBackgroundPage
            runtime.getBackgroundPage = asynchronousGetter("runtime.getBackgroundPage", getBackgroundPage);
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getBrowserInfo
        // NB: Extension pages have it in both namespaces, as in the browser that has it. Content scripts do not.
        if (!isContentScript) {
            runtime.getBrowserInfo = asynchronousGetter("runtime.getBrowserInfo", () => ({ ...bootstrap.browserInfo }));
        }
        const acceptLanguages = () => {
            const languages = call(navigatorLanguagesGetter, navigatorObject);
            const copy = [];
            for (let i = 0; i < languages.length; ++i) call(ArrayPrototypePush, copy, languages[i]);
            return copy;
        };
        const i18n = {
            getMessage,
            getUILanguage: synchronousGetter("i18n.getUILanguage", () => bootstrap.uiLanguage),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/detectLanguage
            detectLanguage: hubFunctions("i18n")(
                "detectLanguage",
                args => {
                    if (args.length !== 1 || typeof args[0] !== "string")
                        throw new TypeErrorConstructor("Incorrect argument types for i18n.detectLanguage.");
                    // Only send what the platform will look at (PageTranslation::MAXIMUM_LANGUAGE_SAMPLE_LENGTH).
                    return [call(StringPrototypeToWellFormed, call(StringPrototypeSlice, args[0], 0, 4096))];
                },
                // The platform reports a single language for the whole sample if it can identify one.
                language =>
                    language
                        ? { isReliable: true, languages: [{ language, percentage: 100 }] }
                        : { isReliable: false, languages: [] }
            ),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getAcceptLanguages
            // NB: These are the languages that the browser asks web servers for, which pages read as navigator.languages.
            getAcceptLanguages: asynchronousGetter("i18n.getAcceptLanguages", acceptLanguages),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getPreferredSystemLanguages
            // NB: The Hub tells the languages of the system only to a script that asks, as a page cannot learn them.
            getPreferredSystemLanguages: hubFunctions("i18n")(
                "getPreferredSystemLanguages",
                atMostArguments("i18n.getPreferredSystemLanguages", 0)
            ),
        };
        // Methods whose only argument is a tab ID or list of IDs. A second argument
        // can only be a callback, where supported.
        const byTabId = (name, normalize = firstArgument, normalizeResult, takesCallback = true) =>
            tabsFunction(
                name,
                atMostArguments(`tabs.${name}`, 1, normalize, takesCallback),
                normalizeResult,
                takesCallback
            );
        const tabs = {
            TAB_ID_NONE: -1,
            SPLIT_VIEW_ID_NONE: -1,
            query: tabsFunction("query", atMostArguments("tabs.query", 1, normalizeTabQuery)),
            get: byTabId("get", tabIdArgument),
            getCurrent: tabsFunction("getCurrent", atMostArguments("tabs.getCurrent", 0), undefinedForNull),
            create: tabsFunction("create", tabNavigationArguments("create", isChrome)),
            update: tabsFunction("update", tabNavigationArguments("update", isChrome)),
            remove: byTabId("remove", tabIdsArgument),
            reload: tabsFunction("reload", atMostArguments("tabs.reload", 2, reloadArguments)),
            // Chrome returns the discarded tab. Firefox also takes a list and always resolves without a value.
            discard: promiseFunction(isChrome, args => {
                const ids = atMostArguments("tabs.discard", 1, tabIdsArgument, isChrome)(args);
                const promise = request("tabs", "discard", ids);
                return isChrome && !ArrayIsArray(ids[0]) ? promise : call(PromisePrototypeThen, promise, nothing);
            }),
            move: tabsFunction("move", atMostArguments("tabs.move", 2, moveTabArguments)),
            highlight: tabsFunction("highlight", atMostArguments("tabs.highlight", 1, highlightTabArguments)),
            duplicate: tabsFunction("duplicate", atMostArguments("tabs.duplicate", 2, duplicateTabArguments)),
            goBack: byTabId("goBack"),
            goForward: byTabId("goForward"),
            getZoom: byTabId("getZoom"),
            setZoom: tabsFunction("setZoom", atMostArguments("tabs.setZoom", 2, zoomArguments)),
            getZoomSettings: byTabId("getZoomSettings"),
            setZoomSettings: tabsFunction(
                "setZoomSettings",
                atMostArguments("tabs.setZoomSettings", 2, zoomSettingsArguments),
                nothing
            ),
            warmup: byTabId("warmup", tabIdArgument, nothing, isChrome),
            detectLanguage: byTabId("detectLanguage"),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/captureVisibleTab
            captureVisibleTab: tabsFunction("captureVisibleTab", captureArguments("captureVisibleTab", isChrome)),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/captureTab
            captureTab: tabsFunction("captureTab", captureArguments("captureTab", isChrome)),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/toggleReaderMode
            // NB: The browser has no reader mode, so no tab can be placed into it.
            toggleReaderMode: stubFunction(isChrome, () => {
                throw new ErrorConstructor("The specified tab cannot be placed into reader mode.");
            }),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/print
            // NB: The browser cannot print a page. print() returns nothing, so it throws to say so.
            print() {
                throw new ErrorConstructor("tabs.print() is not supported");
            },
            printPreview: notSupported(takesCallbacks, "tabs.printPreview"),
            saveAsPDF: stubFunction(takesCallbacks, () => "not_saved"),
            moveInSuccession: tabsFunction(
                "moveInSuccession",
                atMostArguments("tabs.moveInSuccession", 3, successionArguments),
                nothing,
                isChrome
            ),
            // NB: The browser has no groups of tabs.
            group: notSupported(takesCallbacks, "tabs.group"),
            ungroup: byTabId("ungroup", ungroupArguments, nothing, isChrome),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/sendMessage
            connect: (...args) => connectToTab(args, isChrome),
            sendMessage: messageFunction(
                "tabs",
                takesCallbacks,
                atMostArguments("tabs.sendMessage", 3, tabMessageArguments)
            ),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/insertCSS
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/removeCSS
            executeScript: tabsFunction(
                "executeScript",
                tabInjectionArguments("tabs.executeScript", !isChrome),
                isChrome ? null : tabScriptResults
            ),
            insertCSS: tabsFunction("insertCSS", tabInjectionArguments("tabs.insertCSS")),
            removeCSS: tabsFunction("removeCSS", tabInjectionArguments("tabs.removeCSS")),
        };
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/hide
        if (hasPermission("tabHide")) {
            tabs.hide = byTabId("hide", tabIdsArgument, null, isChrome);
            tabs.show = byTabId("show", tabIdsArgument, nothing, isChrome);
        }
        for (let i = 0; i < tabsEventNames.length; ++i)
            tabs[tabsEventNames[i]] = call(MapPrototypeGet, hubEvents, `tabs.${tabsEventNames[i]}`).event;
        // NB: This never fires: a tab keeps its ID.
        const inertTabsEvents = ["onReplaced"];
        if (bootstrap.manifest.manifest_version === 2)
            call(ArrayPrototypePush, inertTabsEvents, "onActiveChanged", "onHighlightChanged", "onSelectionChanged");
        for (let i = 0; i < inertTabsEvents.length; ++i) tabs[inertTabsEvents[i]] = makeEvent().event;
        const api = { runtime, i18n, extension };
        // NB: Only an extension with the storage permission has the storage API.
        if (bootstrap.storage !== null) api.storage = buildStorage(isChrome);
        if (isContentScript) {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/onBeforeScript
            // NB: Only the content scripts of an extension of Manifest V2 whose manifest names the API script of the
            //     user scripts have the event.
            const userScriptsKey = bootstrap.manifest.user_scripts;
            if (
                bootstrap.manifest.manifest_version === 2 &&
                typeof userScriptsKey === "object" &&
                userScriptsKey !== null &&
                typeof userScriptsKey.api_script === "string"
            )
                api.userScripts = { onBeforeScript: onBeforeUserScript.event };
            if (hasPermission("menus")) api.menus = { getTargetElement };
            addSchemaEnums(api, true);
            return api;
        }
        // This namespace contains only enums, supplied by addSchemaEnums().
        api.extensionTypes = {};
        if (hasPermission("identity") && bootstrap.identityRedirectURL !== null) {
            api.identity = {
                getRedirectURL(path) {
                    if (arguments.length > 1 || (path != null && typeof path !== "string"))
                        throw new TypeErrorConstructor("Incorrect argument types for identity.getRedirectURL.");
                    const url = new URLConstructor(bootstrap.identityRedirectURL);
                    url.pathname = path ?? "";
                    return url.href;
                },
                launchWebAuthFlow: hubFunctions("identity")("launchWebAuthFlow", identityArguments),
            };
        }
        api.tabs = tabs;
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows
        const windowsEvent = name => call(MapPrototypeGet, hubEvents, `windows.${name}`).event;
        api.windows = {
            WINDOW_ID_NONE: -1,
            WINDOW_ID_CURRENT: windowIdCurrent,
            get: windowsFunction("get", windowGetArguments("get")),
            getCurrent: windowsFunction("getCurrent", windowGetArguments("getCurrent")),
            getLastFocused: windowsFunction("getLastFocused", windowGetArguments("getLastFocused")),
            getAll: windowsFunction("getAll", windowGetArguments("getAll")),
            create: windowsFunction("create", windowCreateArguments(isChrome)),
            update: windowsFunction("update", atMostArguments("windows.update", 2, windowUpdateArguments)),
            remove: windowsFunction("remove", atMostArguments("windows.remove", 1, firstArgument), nothing),
            onCreated: windowsEvent("onCreated"),
            onRemoved: windowsEvent("onRemoved"),
            onFocusChanged: windowsEvent("onFocusChanged"),
            onBoundsChanged: windowsEvent("onBoundsChanged"),
        };
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions
        const requestPermissions = permissionArguments("request");
        api.permissions = {
            contains: permissionsFunction("contains", permissionArguments("contains")),
            getAll: permissionsFunction("getAll", atMostArguments("permissions.getAll", 0)),
            // NB: The Hub checks the activation too, as it knows of the input that it delivered.
            request: promiseFunction(takesCallbacks, args => {
                const permissions = requestPermissions(args);
                if (!handlingClick && (userActivation === undefined || !call(userActivationIsActive, userActivation))) {
                    return new PromiseConstructor(() => {
                        throw new ErrorConstructor("permissions.request may only be called from a user input handler");
                    });
                }
                handlingClick = false;
                return request("permissions", "request", permissions);
            }),
            remove: permissionsFunction("remove", permissionArguments("remove")),
            onAdded: onPermissionsAdded.event,
            onRemoved: onPermissionsRemoved.event,
        };
        // NB: Only an extension with the alarms permission has the alarms API.
        if (bootstrap.alarms === true) api.alarms = buildAlarms();
        // NB: Only an extension with the scripting permission has the scripting API.
        if (hasPermission("scripting")) api.scripting = buildScripting(isChrome);
        if (bootstrap.manifest.manifest_version === 2) api.contentScripts = buildContentScripts(isChrome);
        const userScriptsKey = bootstrap.manifest.user_scripts;
        if (bootstrap.manifest.manifest_version === 2 && typeof userScriptsKey === "object" && userScriptsKey !== null)
            api.userScripts = buildUserScripts(isChrome);
        if (bootstrap.manifest.manifest_version === 3 && hasPermission("userScripts")) {
            runtime.onUserScriptMessage = onUserScriptMessage.event;
            runtime.onUserScriptConnect = onUserScriptConnect.event;
            const userScriptFunction = hubFunctions("userScripts");
            api.userScripts = {
                configureWorld: userScriptFunction("configureWorld", firstArgument, nothing),
                register: userScriptFunction("register", firstArgument, nothing),
                unregister: userScriptFunction("unregister", firstArgument, nothing),
                getScripts: userScriptFunction("getScripts"),
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies
        if (hasPermission("cookies")) {
            const cookiesFunction = hubFunctions("cookies");
            const byCookie = (name, extraKeys = []) => {
                const keys = ["url", "name", "storeId", "firstPartyDomain", "partitionKey"];
                for (let i = 0; i < extraKeys.length; ++i) call(ArrayPrototypePush, keys, extraKeys[i]);
                return cookiesFunction(name, objectArgument(`cookies.${name}`, keys));
            };
            api.cookies = {
                get: byCookie("get"),
                getAll: byCookie("getAll", ["domain", "path", "secure", "session"]),
                set: byCookie("set", ["value", "domain", "path", "secure", "httpOnly", "sameSite", "expirationDate"]),
                remove: byCookie("remove"),
                getAllCookieStores: cookiesFunction(
                    "getAllCookieStores",
                    atMostArguments("cookies.getAllCookieStores", 0)
                ),
                onChanged: onCookieChanged.event,
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads
        if (hasPermission("downloads")) {
            const downloadsFunction = hubFunctions("downloads");
            // Copying a Map or Date into an object would give an empty query, which matches every download.
            const queryFunction = method =>
                promiseFunction(
                    takesCallbacks,
                    atMostArguments(method, 1, args => {
                        if (!isPlainObject(args[0]))
                            throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
                        return queryDownloads(args[0], method);
                    })
                );
            const byDownloadId = name =>
                downloadsFunction(name, atMostArguments(`downloads.${name}`, 1, firstArgument), nothing);
            const downloadOptions = objectArgument(
                "downloads.download",
                [
                    "url",
                    "filename",
                    "incognito",
                    "cookieStoreId",
                    "conflictAction",
                    "saveAs",
                    "method",
                    "headers",
                    "body",
                    "allowHttpErrors",
                ],
                "options"
            );
            const downloadsNotSupported = name => notSupported(takesCallbacks, `downloads.${name}`);
            api.downloads = {
                download: downloadsFunction("download", downloadOptions),
                search: queryFunction("downloads.search"),
                cancel: byDownloadId("cancel"),
                erase: queryFunction("downloads.erase"),
                pause: byDownloadId("pause"),
                resume: byDownloadId("resume"),
                open: downloadsNotSupported("open"),
                show: downloadsNotSupported("show"),
                showDefaultFolder: downloadsNotSupported("showDefaultFolder"),
                removeFile: downloadsNotSupported("removeFile"),
                getFileIcon: promiseFunction(takesCallbacks, atMostArguments("downloads.getFileIcon", 2, getFileIcon)),
                onCreated: onDownloadCreated.event,
                onChanged: onDownloadChanged.event,
                onErased: onDownloadErased.event,
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData
        if (hasPermission("browsingData")) {
            const browsingData = hubFunctions("browsingData");
            const checkedCall = checkedCalls("browsingData");
            const removal = (name, type = null) => {
                const count = type === null ? 2 : 1;
                const method = `browsingData.${name}`;
                const normalize = atMostArguments(method, count, args =>
                    removeBrowsingDataArguments(args, method, type)
                );
                return checkedCall(name, count, true, browsingData("remove", normalize, nothing));
            };
            api.browsingData = {
                remove: removal("remove"),
                removeCache: removal("removeCache", "cache"),
                removeCacheStorage: removal("removeCacheStorage", "cacheStorage"),
                removeCookies: removal("removeCookies", "cookies"),
                removeDownloads: removal("removeDownloads", "downloads"),
                removeHistory: removal("removeHistory", "history"),
                removeIndexedDB: removal("removeIndexedDB", "indexedDB"),
                removeLocalStorage: removal("removeLocalStorage", "localStorage"),
                removeServiceWorkers: removal("removeServiceWorkers", "serviceWorkers"),
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/topSites/get
        if (hasPermission("topSites")) {
            api.topSites = {
                get: hubFunctions("topSites")("get", atMostArguments("topSites.get", 1, topSitesArguments)),
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history
        if (hasPermission("history")) {
            const invoke = hubFunctions("history");
            const checkedCall = checkedCalls("history");
            const historyFunction = (name, count, normalize, result) =>
                checkedCall(name, count, true, invoke(name, normalize, result));
            api.history = {
                search: historyFunction(
                    "search",
                    1,
                    objectArgument(
                        "history.search",
                        ["text", "startTime", "endTime", "maxResults"],
                        "query",
                        historyQuery
                    )
                ),
                addUrl: historyFunction(
                    "addUrl",
                    1,
                    objectArgument(
                        "history.addUrl",
                        ["url", "title", "transition", "visitTime"],
                        "details",
                        details => {
                            details.visitTime = queryTime(details.visitTime, true);
                            return details;
                        }
                    ),
                    nothing
                ),
                deleteAll: historyFunction("deleteAll", 0, atMostArguments("history.deleteAll", 0), nothing),
                deleteUrl: historyFunction(
                    "deleteUrl",
                    1,
                    objectArgument("history.deleteUrl", ["url"], "details", details => details.url),
                    nothing
                ),
                onVisited: onHistoryVisited.event,
                onTitleChanged: onHistoryTitleChanged.event,
                onVisitRemoved: onHistoryVisitRemoved.event,
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks
        if (hasPermission("bookmarks")) {
            const bookmarksFunction = hubFunctions("bookmarks");
            const checkIndex = index => {
                if (index != null && !NumberIsInteger(index)) throw new TypeErrorConstructor("Invalid bookmark index");
            };
            api.bookmarks = {
                create: bookmarksFunction(
                    "create",
                    atMostArguments("bookmarks.create", 1, args => {
                        const { title, url, type, parentId, index } = queryObject(
                            args,
                            "bookmarks.create",
                            ["title", "url", "type", "parentId", "index"],
                            "bookmark"
                        );
                        checkIndex(index);
                        return [{ title, url, type, parentId, index }];
                    })
                ),
                update: bookmarksFunction("update", atMostArguments("bookmarks.update", 2, firstTwoArguments)),
                move: bookmarksFunction(
                    "move",
                    atMostArguments("bookmarks.move", 2, args => {
                        if (args.length !== 2) throw new TypeErrorConstructor("Expected an ID and a destination");
                        const { parentId, index } = queryObject(
                            [args[1]],
                            "bookmarks.move",
                            ["parentId", "index"],
                            "destination"
                        );
                        checkIndex(index);
                        return [args[0], { parentId, index }];
                    })
                ),
                remove: bookmarksFunction("remove", atMostArguments("bookmarks.remove", 1, firstArgument), nothing),
                removeTree: bookmarksFunction(
                    "removeTree",
                    atMostArguments("bookmarks.removeTree", 1, firstArgument),
                    nothing
                ),
                get: bookmarksFunction("get"),
                getChildren: bookmarksFunction("getChildren"),
                getRecent: bookmarksFunction("getRecent"),
                getSubTree: bookmarksFunction("getSubTree"),
                getTree: bookmarksFunction("getTree", () => []),
                search: bookmarksFunction("search"),
                onCreated: onBookmarkCreated.event,
                onChanged: onBookmarkChanged.event,
                onMoved: onBookmarkMoved.event,
                onRemoved: onBookmarkRemoved.event,
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/sessions
        // NB: Only closed tabs are kept, so no closed window is listed or restored.
        if (hasPermission("sessions")) {
            const sessionsFunction = hubFunctions("sessions");
            const checkedCall = checkedCalls("sessions");
            const closedSession = (name, count, normalize, result) =>
                checkedCall(
                    name,
                    count,
                    true,
                    sessionsFunction(name, atMostArguments(`sessions.${name}`, count, normalize), result)
                );
            // Firefox accepts an unused optional callback slot on value lookups and removals.
            const getOrRemoveValueArguments = args => {
                if (args.length === 3 && args[2] == null) args.length = 2;
                return args;
            };
            const setValueArguments = args => {
                if (args.length === 3 && args[2] === undefined)
                    throw new ErrorConstructor("An unexpected error occurred");
                return args;
            };
            // The Hub answers with a list so that a stored null is distinct from a missing key.
            const sessionValue = items => (items.length === 0 ? undefined : items[0]);
            api.sessions = {
                MAX_SESSION_RESULTS: 25,
                getRecentlyClosed: closedSession("getRecentlyClosed", 1, args => {
                    if (args[0] == null) return [null];
                    const filter = queryObject(args, "sessions.getRecentlyClosed", ["maxResults"], "filter");
                    const maxResults = ObjectHasOwn(filter, "maxResults") ? filter.maxResults : undefined;
                    if (maxResults != null && !NumberIsInteger(maxResults))
                        throw new TypeErrorConstructor("maxResults must be an integer from 0 to 25");
                    return [{ __proto__: null, maxResults }];
                }),
                restore: closedSession("restore", 1, args => {
                    if (args[0] != null && typeof args[0] !== "string")
                        throw new TypeErrorConstructor("The sessionId is not a string");
                    return firstArgument(args);
                }),
                forgetClosedTab: closedSession(
                    "forgetClosedTab",
                    2,
                    args => {
                        if (!NumberIsInteger(args[0]) || typeof args[1] !== "string")
                            throw new TypeErrorConstructor("Incorrect argument types for sessions.forgetClosedTab.");
                        return args;
                    },
                    nothing
                ),
                forgetClosedWindow: closedSession(
                    "forgetClosedWindow",
                    1,
                    args => {
                        if (typeof args[0] !== "string")
                            throw new TypeErrorConstructor("Incorrect argument types for sessions.forgetClosedWindow.");
                        return args;
                    },
                    nothing
                ),
                getTabValue: sessionsFunction("getTabValue", getOrRemoveValueArguments, sessionValue),
                setTabValue: sessionsFunction("setTabValue", setValueArguments, nothing),
                removeTabValue: sessionsFunction("removeTabValue", getOrRemoveValueArguments, nothing),
                getWindowValue: sessionsFunction("getWindowValue", getOrRemoveValueArguments, sessionValue),
                setWindowValue: sessionsFunction("setWindowValue", setValueArguments, nothing),
                removeWindowValue: sessionsFunction("removeWindowValue", getOrRemoveValueArguments, nothing),
                onChanged: onSessionsChanged.event,
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/dns/resolve
        if (hasPermission("dns")) {
            api.dns = {
                resolve: hubFunctions("dns")(
                    "resolve",
                    atMostArguments("dns.resolve", 2, dnsArguments, false),
                    null,
                    isChrome
                ),
            };
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/search
        if (hasPermission("search")) {
            const searchFunction = hubFunctions("search");
            api.search = {
                get: searchFunction("get", atMostArguments("search.get", 0, firstArgument, isChrome), null, isChrome),
                query: searchFunction(
                    "query",
                    objectArgument("search.query", ["text", "disposition", "tabId"], "queryInfo")
                ),
                search: searchFunction(
                    "search",
                    objectArgument(
                        "search.search",
                        ["query", "engine", "disposition", "tabId"],
                        "searchProperties",
                        null,
                        isChrome
                    ),
                    null,
                    isChrome
                ),
            };
        }
        // Reading the theme and listening for changes require no permission.
        const theme = hubFunctions("theme");
        api.theme = {
            getCurrent: theme("getCurrent", args => themeWindow(args, "getCurrent"), null, false),
            onUpdated: onThemeUpdated.event,
        };
        if (hasPermission("theme")) {
            api.theme.update = theme("update", themeUpdateArguments, nothing, false);
            api.theme.reset = theme("reset", args => themeWindow(args, "reset"), nothing, false);
        }

        addStubs(api, isChrome);
        // NB: Only an extension with the webNavigation permission has the webNavigation API.
        if (bootstrap.webNavigation === true) {
            const webNavigationFunction = hubFunctions("webNavigation");
            const frameQuery = (name, keys) =>
                webNavigationFunction(
                    name,
                    objectArgument(`webNavigation.${name}`, keys, "details", details => {
                        for (let i = 0; i < keys.length; ++i) {
                            const key = keys[i];
                            const value = details[key];
                            if (value == null) continue;
                            if (key === "documentId") {
                                if (typeof value !== "string")
                                    throw new TypeErrorConstructor("documentId must be a string");
                            } else if (!NumberIsSafeInteger(value)) {
                                throw new TypeErrorConstructor(`${key} must be an integer`);
                            }
                        }
                        return details;
                    })
                );
            const webNavigation = {
                // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getFrame
                getFrame: frameQuery("getFrame", ["tabId", "frameId", "documentId", "processId"]),
                // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getAllFrames
                getAllFrames: frameQuery("getAllFrames", ["tabId"]),
            };
            for (let i = 0; i < webNavigationEventNames.length; ++i)
                webNavigation[webNavigationEventNames[i]] = webNavigationEvents[webNavigationEventNames[i]];
            api.webNavigation = webNavigation;
        }
        if (bootstrap.declarativeNetRequest) {
            const method = hubFunctions("declarativeNetRequest");
            const getRules = name => {
                const operation = `declarativeNetRequest.${name}`;
                return method(
                    name,
                    atMostArguments(operation, 1, args => {
                        if (args[0] == null) return [null];
                        return [queryObject(args, operation, ["ruleIds"], "filter")];
                    })
                );
            };
            const updateRules = name =>
                method(
                    name,
                    objectArgument(`declarativeNetRequest.${name}`, ["addRules", "removeRuleIds"], "options"),
                    nothing
                );
            // FIXME: Implement getMatchedRules, onRuleMatchedDebug, testMatchOutcome and setExtensionActionOptions.
            api.declarativeNetRequest = {
                ...bootstrap.declarativeNetRequest,
                getDisabledRuleIds: method(
                    "getDisabledRuleIds",
                    objectArgument("declarativeNetRequest.getDisabledRuleIds", ["rulesetId"], "options")
                ),
                updateStaticRules: method(
                    "updateStaticRules",
                    objectArgument(
                        "declarativeNetRequest.updateStaticRules",
                        ["rulesetId", "enableRuleIds", "disableRuleIds"],
                        "options"
                    ),
                    nothing
                ),
                updateEnabledRulesets: method(
                    "updateEnabledRulesets",
                    objectArgument(
                        "declarativeNetRequest.updateEnabledRulesets",
                        ["enableRulesetIds", "disableRulesetIds"],
                        "updateRulesetOptions"
                    ),
                    nothing
                ),
                getEnabledRulesets: method(
                    "getEnabledRulesets",
                    atMostArguments("declarativeNetRequest.getEnabledRulesets", 0)
                ),
                getAvailableStaticRuleCount: method(
                    "getAvailableStaticRuleCount",
                    atMostArguments("declarativeNetRequest.getAvailableStaticRuleCount", 0)
                ),
                isRegexSupported: method(
                    "isRegexSupported",
                    objectArgument(
                        "declarativeNetRequest.isRegexSupported",
                        ["regex", "isCaseSensitive", "requireCapturing"],
                        "regexOptions"
                    )
                ),
                getDynamicRules: getRules("getDynamicRules"),
                getSessionRules: getRules("getSessionRules"),
                updateDynamicRules: updateRules("updateDynamicRules"),
                updateSessionRules: updateRules("updateSessionRules"),
            };
        }
        // NB: Only an extension with the proxy permission has the proxy API.
        if (bootstrap.proxy === true) {
            api.proxy ??= {};
            api.proxy.onRequest = onProxyRequest;
            api.proxy.onError = onProxyError.event;
        }
        // NB: Only an extension with the webRequest permission has the webRequest API.
        if (bootstrap.webRequest === true) {
            const webRequest = {
                // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/handlerBehaviorChanged
                // NB: No memory cache serves a response to a request that a listener may see, and no cache keeps what a
                //     listener changed, so there is nothing to flush.
                handlerBehaviorChanged: stubFunction(takesCallbacks, nothing),
                MAX_HANDLER_BEHAVIOR_CHANGED_CALLS_PER_10_MINUTES: 20,
            };
            for (let i = 0; i < webRequestEventNames.length; ++i)
                webRequest[webRequestEventNames[i]] = webRequestEvents[webRequestEventNames[i]];
            // NB: As in other browsers, from manifest version 3 on, filters need the webRequestFilterResponse
            //     permission.
            if (bootstrap.manifest.manifest_version < 3 || hasPermission("webRequestFilterResponse")) {
                webRequest.filterResponseData = filterResponseData;
            } else {
                webRequest.filterResponseData = () => {
                    throw new ErrorConstructor('Missing required "webRequestFilterResponse" permission');
                };
                call(WeakSetPrototypeAdd, missingPermissionFunctions, webRequest.filterResponseData);
            }
            api.webRequest = webRequest;
        }
        // NB: Only an extension with a toolbar button has the API of the button.
        if (bootstrap.action !== null) api[bootstrap.action] = buildAction(bootstrap.action, isChrome);
        if (bootstrap.pageAction) api.pageAction = buildAction("pageAction", isChrome);
        if (bootstrap.sidebarAction) api.sidebarAction = buildSidebarAction(isChrome);
        if (hasPermission("sidePanel") || (isChrome && call(ArrayPrototypeIncludes, previousNames, "sidePanel"))) {
            const panel = hubFunctions("sidePanel");
            const openOptions = panelOptions("open", ["tabId", "windowId"]);
            const closeOptions = panelOptions("close", ["tabId", "windowId"]);
            api.sidePanel = {
                setOptions: panel("setOptions", panelOptions("setOptions", ["tabId", "path", "enabled"]), nothing),
                getOptions: panel("getOptions", panelOptions("getOptions", ["tabId"])),
                setPanelBehavior: panel(
                    "setPanelBehavior",
                    panelOptions("setPanelBehavior", ["openPanelOnActionClick"]),
                    nothing
                ),
                getPanelBehavior: panel("getPanelBehavior", atMostArguments("sidePanel.getPanelBehavior", 0)),
                getLayout: panel("getLayout", atMostArguments("sidePanel.getLayout", 0)),
                open: promiseFunction(takesCallbacks, async args => {
                    const options = openOptions(args);
                    if (!handlingClick && !call(isActive, activation))
                        throw new ErrorConstructor(
                            "`sidePanel.open()` may only be called in response to a user gesture."
                        );
                    await request("sidePanel", "open", options);
                }),
                close: promiseFunction(takesCallbacks, async args => {
                    await request("sidePanel", "close", closeOptions(args));
                }),
                onOpened: onPanelOpened.event,
                onClosed: onPanelClosed.event,
            };
            if (isChrome) {
                const names = ObjectKeys(api.sidePanel);
                for (let i = 0; i < names.length; ++i) {
                    const name = names[i];
                    const method = api.sidePanel[name];
                    if (typeof method !== "function") continue;
                    api.sidePanel[name] = function (...args) {
                        if (!hasPermission("sidePanel"))
                            throw new ErrorConstructor(`'sidePanel.${name}' is not available in this context.`);
                        return ReflectApply(method, this, args);
                    };
                }
            }
        }
        // NB: Only an extension with the publicSuffix permission has the publicSuffix API.
        if (bootstrap.publicSuffix === true) api.publicSuffix = publicSuffixAPI;
        addSchemaEnums(api, false);
        return api;
    }

    // The largest width and height of the images of an icon that the Hub gets, which is twice that of the icons of the
    // toolbar, so that they are sharp on screens of two pixels per point too.
    const MAX_ICON_IMAGE_SIZE = 64;
    const HEX_BYTES = [];
    for (let i = 0; i < 256; ++i) HEX_BYTES[i] = (i < 16 ? "0" : "") + call(NumberPrototypeToString, i, 16);

    // An icon can be an extension file relative to this page or an inline image. Tab Center Reborn
    // uses data: URLs to supply SVG icons in the colors of the current theme.
    async function loadIconBitmap(path) {
        if (typeof path !== "string") throw new TypeErrorConstructor("The path is not a string");
        const url = new URLConstructor(path, globalObject.location.href).href;
        if (
            !call(StringPrototypeStartsWith, url, bootstrap.baseURL) &&
            !call(RegExpPrototypeExec, /^data:image\//i, url)
        )
            throw new ErrorConstructor("The icon's path is not a file of the extension");
        let response;
        try {
            response = await call(fetchFunction, globalObject, url);
        } catch {
            throw new ErrorConstructor(`The icon ${path} could not be loaded`);
        }
        if (!response.ok) throw new ErrorConstructor(`The icon ${path} could not be loaded`);
        const blob = await response.blob();
        // NB: An image element decodes an SVG image as every image of a page is, with no scripts and no resources of its
        //     own, and the canvas rasterizes it at the size that the icon is drawn at. A page with no document has no
        //     image element, and gets the error of createImageBitmap() for an SVG image.
        if (!call(RegExpPrototypeExec, /^image\/svg\+xml(?:;|$)/i, blob.type) || ImageConstructor === undefined)
            return await call(createImageBitmapFunction, globalObject, blob);
        const image = new ImageConstructor();
        image.src = url;
        try {
            await call(HTMLImageElementPrototypeDecode, image);
        } catch {
            throw new ErrorConstructor(`The icon ${path} could not be decoded`);
        }
        // NB: An SVG image is drawn as large as an icon goes, keeping its aspect ratio, or square if it has none.
        const hasSize = image.naturalWidth > 0 && image.naturalHeight > 0;
        const width = hasSize ? image.naturalWidth : 1;
        const height = hasSize ? image.naturalHeight : 1;
        const scale = MAX_ICON_IMAGE_SIZE / MathMax(width, height);
        image.width = MathMax(1, MathRound(width * scale));
        image.height = MathMax(1, MathRound(height * scale));
        return image;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction/ImageDataType
    // The image of a path or an ImageData as the Hub reads it: scaled down to fit MAX_ICON_IMAGE_SIZE, with its pixels
    // as hexadecimal of RGBA.
    async function iconImageForHub(image, isPath) {
        if (!isPath && (image === null || typeof image !== "object"))
            throw new TypeErrorConstructor("The image data is not an ImageData");
        const bitmap = isPath
            ? await loadIconBitmap(image)
            : await call(createImageBitmapFunction, globalObject, image);
        const scale = MAX_ICON_IMAGE_SIZE / MathMax(bitmap.width, bitmap.height, MAX_ICON_IMAGE_SIZE);
        const width = MathMax(1, MathRound(bitmap.width * scale));
        const height = MathMax(1, MathRound(bitmap.height * scale));
        const canvas = new OffscreenCanvasConstructor(width, height);
        const context = canvas.getContext("2d");
        context.drawImage(bitmap, 0, 0, width, height);
        const data = context.getImageData(0, 0, width, height).data;
        let hex = "";
        for (let i = 0; i < data.length; ++i) hex += HEX_BYTES[data[i]];
        return { width, height, data: hex };
    }

    // A clear() or update() can immediately follow a create() whose icon is still loading. Send the
    // calls of both namespaces in order, even when one fails. Take the arguments at the time of the call.
    function notificationFunction(method, count, normalize) {
        const check = atMostArguments(`notifications.${method}`, count, normalize);
        return promiseFunction(takesCallbacks, args => {
            const result = sendNotification(method, check(args));
            pendingNotification = call(PromisePrototypeThen, result, nothing, nothing);
            return result;
        });
    }

    async function sendNotification(method, args) {
        let serialized;
        let serializationFailed = false;
        let serializationError;
        try {
            serialized = serialize(args, true);
        } catch (error) {
            serializationFailed = true;
            serializationError = error;
        }
        if (pendingNotification !== null) await pendingNotification;
        if (serializationFailed) throw serializationError;
        const requestArgs = JSONParse(serialized);
        if (method === "create" || method === "update") {
            const icon = requestArgs[1]?.iconUrl;
            let image = null;
            if (typeof icon === "string" && icon !== "") {
                try {
                    const path = new URLConstructor(icon, bootstrap.baseURL).href;
                    image = await iconImageForHub(path, true);
                } catch {
                    // Show the notification without an icon if its image cannot be loaded.
                }
            }
            requestArgs[2] = image;
        }
        return request("notifications", method, requestArgs);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction/setIcon
    // NB: The page loads and decodes the images that the paths name, so that the Hub gets only their pixels, of each
    //     size: an ImageData or a path is that of the icon of 16 pixels.
    async function setIconDetailsForHub(details) {
        if (details === null || typeof details !== "object")
            throw new TypeErrorConstructor("The details are not an object");
        const forHub = { tabId: details.tabId ?? null, windowId: details.windowId ?? null };
        // NB: An ImageData has no keys of its own, but it is no empty object.
        const isEmpty = value =>
            value === undefined ||
            value === null ||
            (typeof value === "object" && typeof value.width !== "number" && ObjectKeys(value).length === 0);
        // INTEROP: Details with neither image data nor a path give the button the icon of the manifest again.
        const isPath = isEmpty(details.imageData);
        const source = isPath ? details.path : details.imageData;
        if (isEmpty(source)) {
            forHub.imageData = null;
            return forHub;
        }
        const sized =
            typeof source === "string" || (!isPath && typeof source.width === "number") ? { 16: source } : source;
        const sizes = ObjectKeys(sized);
        const images = {};
        for (let i = 0; i < sizes.length; ++i) images[sizes[i]] = await iconImageForHub(sized[sizes[i]], isPath);
        forHub.imageData = images;
        return forHub;
    }

    // A canvas keeps its fill style when the assignment is invalid. Parse twice with different initial
    // values to distinguish a CSS color from an ignored assignment. The Hub needs just the RGBA bytes.
    function parseCSSColor(context, value) {
        context.fillStyle = "#000000";
        context.fillStyle = value;
        const serialized = context.fillStyle;
        context.fillStyle = "#ffffff";
        context.fillStyle = value;
        if (context.fillStyle !== serialized) return null;
        let color;
        if (serialized[0] === "#") {
            const byte = i => NumberParseInt(call(StringPrototypeSlice, serialized, i, i + 2), 16);
            color = [byte(1), byte(3), byte(5), 255];
        } else {
            // NB: A color that is not opaque serializes as rgba(r, g, b, a).
            const components = call(
                StringPrototypeSplit,
                call(StringPrototypeSlice, serialized, call(StringPrototypeIndexOf, serialized, "(") + 1, -1),
                ","
            );
            color = [+components[0], +components[1], +components[2], MathRound(+components[3] * 255)];
        }
        return color;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/theme/Theme
    const themeColors = [
        "accentcolor",
        "bookmark_text",
        "button_background_active",
        "button_background_hover",
        "frame",
        "frame_inactive",
        "icons",
        "icons_attention",
        "ntp_background",
        "ntp_card_background",
        "ntp_text",
        "popup",
        "popup_border",
        "popup_highlight",
        "popup_highlight_text",
        "popup_text",
        "sidebar",
        "sidebar_border",
        "sidebar_highlight",
        "sidebar_highlight_text",
        "sidebar_text",
        "tab_background_separator",
        "tab_background_text",
        "tab_line",
        "tab_loading",
        "tab_selected",
        "tab_text",
        "textcolor",
        "toolbar",
        "toolbar_bottom_separator",
        "toolbar_field",
        "toolbar_field_border",
        "toolbar_field_border_focus",
        "toolbar_field_focus",
        "toolbar_field_highlight",
        "toolbar_field_highlight_text",
        "toolbar_field_separator",
        "toolbar_field_text",
        "toolbar_field_text_focus",
        "toolbar_text",
        "toolbar_top_separator",
        "toolbar_vertical_separator",
    ];

    function themeWindow(args, method) {
        const id = args[0] ?? null;
        if (args.length > 1 || (id !== null && !NumberIsSafeInteger(id)))
            throw new TypeErrorConstructor(`Incorrect argument types for theme.${method}.`);
        return [id];
    }

    // Firefox returns the full object for a part that was given, filling in missing properties with null.
    function themeUpdateArguments(args) {
        const invalid = () => {
            throw new TypeErrorConstructor("Incorrect argument types for theme.update.");
        };
        const windowId = args.length === 2 ? (args[0] ?? null) : null;
        const details = args[args.length - 1];
        const object = value => value !== null && typeof value === "object" && !ArrayIsArray(value);
        if (
            args.length < 1 ||
            args.length > 2 ||
            (windowId !== null && !NumberIsSafeInteger(windowId)) ||
            !object(details)
        )
            invalid();

        const { colors, images, properties, ...other } = details;
        const normalized = { __proto__: null, colors: null, images: null, properties: null, ...other };
        // Keep getCurrent() and onUpdated in sync with the colors sent to the UI.
        if (typeof normalized.toJSON === "function") delete normalized.toJSON;
        const parsed = ObjectCreate(null);
        if (colors != null) {
            if (!object(colors)) invalid();
            normalized.colors = ObjectCreate(null);
            let context;
            for (let i = 0; i < themeColors.length; ++i) normalized.colors[themeColors[i]] = null;
            // Preserve custom entries for readers, too. Send the UI only the recognized colors.
            const keys = ObjectKeys(colors);
            for (let i = 0; i < keys.length; ++i) {
                const key = keys[i];
                const known = key in normalized.colors;
                let value = colors[key] ?? null;
                if (known && typeof value === "string") {
                    context ??= new OffscreenCanvasConstructor(1, 1).getContext("2d");
                    const rgba = parseCSSColor(context, value);
                    if (rgba) parsed[key] = rgba;
                } else if (value !== null && typeof value !== "string") {
                    if (!ArrayIsArray(value) || (value.length !== 3 && value.length !== 4)) invalid();
                    const r = value[0],
                        g = value[1],
                        b = value[2],
                        a = value.length === 4 ? value[3] : 1;
                    const byte = n => NumberIsInteger(n) && n >= 0 && n <= 255;
                    if (!NumberIsFinite(r) || !NumberIsFinite(g) || !NumberIsFinite(b) || !NumberIsFinite(a)) invalid();
                    if (value.length === 3 && (!byte(r) || !byte(g) || !byte(b))) invalid();
                    value = value.length === 3 ? [r, g, b] : [r, g, b, a];
                    const channel = n => (n < 0 ? 0 : n > 255 ? 255 : MathRound(n));
                    if (known) parsed[key] = [channel(r), channel(g), channel(b), channel(a * 255)];
                }
                normalized.colors[key] = value;
            }
        }
        // An update with an unsupported background must not replace the visible theme.
        if (images != null) invalid();
        if (properties != null) {
            if (!object(properties)) invalid();
            const scheme = value => {
                if (value == null) return null;
                if (!call(ArrayPrototypeIncludes, ["dark", "light", "system", "auto"], value)) invalid();
                return value;
            };
            const { color_scheme, content_color_scheme, ...extra } = properties;
            const keys = ObjectKeys(extra);
            for (let i = 0; i < keys.length; ++i) {
                if (typeof extra[keys[i]] !== "string") invalid();
            }
            normalized.properties = {
                color_scheme: scheme(color_scheme),
                content_color_scheme: scheme(content_color_scheme),
                ...extra,
            };
            if (color_scheme === "dark" || color_scheme === "light") parsed.color_scheme = color_scheme;
        }
        return [windowId, normalized, parsed];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction/ColorValue
    // The details of a setter of a badge color, with a CSS color as the RGBA bytes that the Hub reads. The engine parses
    // the color, as a canvas does its fill style, so that the Hub parses no CSS. A string that is no color goes to the
    // Hub as it is, which refuses it.
    function badgeColorDetailsForHub(args) {
        const details = args[0];
        if (details.color == null) return [details];
        if (ArrayIsArray(details.color)) {
            if (details.color.length !== 4) throw new TypeErrorConstructor("The color is not a color");
            details.color = mapArgumentArray(details.color, component => {
                if (typeof component !== "number") throw new TypeErrorConstructor("The color is not a color");
                return component;
            });
            return [details];
        }
        if (typeof details.color !== "string") throw new TypeErrorConstructor("The color is not a color");
        const context = new OffscreenCanvasConstructor(1, 1).getContext("2d");
        const color = parseCSSColor(context, details.color);
        if (!color) return [details];
        details.color = color;
        return [details];
    }

    // A target that disappears during serialization would change the default for every tab.
    function checkActionTarget({ tabId, windowId }) {
        if ((tabId != null && typeof tabId !== "number") || (windowId != null && typeof windowId !== "number"))
            throw new TypeErrorConstructor("Invalid arguments");
    }

    function actionDetails(namespaceName, name, keys, normalize = firstArgument, takesCallback = true) {
        const method = `${namespaceName}.${name}`;
        call(ArrayPrototypePush, keys, "tabId");
        if (namespaceName !== "pageAction") call(ArrayPrototypePush, keys, "windowId");
        return atMostArguments(
            method,
            1,
            args => {
                // Check the same values that the Hub will receive, even for getters and objects with toJSON().
                const details = { __proto__: null, ...queryObject(args, method, keys, "details") };
                checkActionTarget(details);
                if (
                    (details.title != null && typeof details.title !== "string") ||
                    (details.text != null && typeof details.text !== "string") ||
                    (details.popup != null && typeof details.popup !== "string") ||
                    (details.panel != null && typeof details.panel !== "string")
                )
                    throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
                return normalize([details]);
            },
            takesCallback
        );
    }

    function popupArguments(args) {
        // An empty string disables the popup and null clears the override.
        const details = args[0];
        if (details.popup) details.popup = resolveExtensionPageURL(details.popup);
        return args;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/pageAction
    // The API of the extension's toolbar button, whose state the Hub keeps.
    function buildAction(namespaceName, isChrome) {
        const hubFunction = hubFunctions(namespaceName);
        const checkedCall = checkedCalls(namespaceName);
        const getter = (name, takesCallback = true) =>
            checkedCall(
                name,
                1,
                takesCallback,
                hubFunction(
                    name,
                    actionDetails(namespaceName, name, [], firstArgument, takesCallback),
                    null,
                    takesCallback
                )
            );
        const setter = name => {
            const method = `${namespaceName}.${name}`;
            const argumentsForHub = atMostArguments(method, 1, args => {
                if (args[0] != null && typeof args[0] !== "number")
                    throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
                return firstArgument(args);
            });
            return checkedCall(name, 1, true, hubFunction(name, argumentsForHub, nothing));
        };
        const propertySetter = (name, key, normalize, takesCallback = true) =>
            checkedCall(
                name,
                1,
                takesCallback,
                hubFunction(
                    name,
                    actionDetails(namespaceName, name, [key], normalize, takesCallback),
                    nothing,
                    takesCallback
                )
            );
        const iconArguments = actionDetails(namespaceName, "setIcon", ["path", "imageData"]);
        const openMethod = `${namespaceName}.openPopup`;
        const openArguments = atMostArguments(
            openMethod,
            namespaceName === "pageAction" ? 0 : 1,
            args => {
                if (args[0] == null) return [null];
                const options = { __proto__: null, ...queryObject(args, openMethod, ["windowId"], "options") };
                checkActionTarget(options);
                return [options.windowId == null ? null : options];
            },
            isChrome
        );
        const action = {
            getTitle: getter("getTitle"),
            setTitle: propertySetter("setTitle", "title", firstArgument, isChrome || namespaceName !== "pageAction"),
            getPopup: getter("getPopup"),
            setPopup: propertySetter("setPopup", "popup", popupArguments, isChrome || namespaceName !== "pageAction"),
            setIcon: checkedCall(
                "setIcon",
                1,
                takesCallbacks,
                promiseFunction(takesCallbacks, args =>
                    call(
                        PromisePrototypeThen,
                        call(PromisePrototypeThen, setIconDetailsForHub(iconArguments(args)[0]), details =>
                            request(namespaceName, "setIcon", [details])
                        ),
                        nothing
                    )
                )
            ),
            openPopup: hubFunction("openPopup", openArguments, nothing, isChrome),
            onClicked: namespaceName === "pageAction" ? onPageActionClicked.event : onActionClicked.event,
        };
        if (namespaceName === "pageAction") {
            action.show = setter("show");
            action.hide = setter("hide");
            action.isShown = getter("isShown", isChrome);
            return action;
        }
        action.getBadgeText = getter("getBadgeText");
        action.setBadgeText = propertySetter("setBadgeText", "text");
        action.getBadgeBackgroundColor = getter("getBadgeBackgroundColor");
        action.setBadgeBackgroundColor = propertySetter("setBadgeBackgroundColor", "color", badgeColorDetailsForHub);
        action.getBadgeTextColor = getter("getBadgeTextColor", isChrome);
        action.setBadgeTextColor = propertySetter("setBadgeTextColor", "color", badgeColorDetailsForHub, isChrome);
        action.enable = setter("enable");
        action.disable = setter("disable");
        // Firefox accepts an optional details object and Chromium accepts an optional tab ID.
        const enabledMethod = `${namespaceName}.isEnabled`;
        const enabledArguments = atMostArguments(
            enabledMethod,
            1,
            args => {
                if (args[0] == null || typeof args[0] === "number") return firstArgument(args);
                const details = {
                    __proto__: null,
                    ...queryObject(args, enabledMethod, ["tabId", "windowId"], "details"),
                };
                checkActionTarget(details);
                return [details];
            },
            isChrome
        );
        action.isEnabled = checkedCall(
            "isEnabled",
            1,
            isChrome,
            hubFunction("isEnabled", enabledArguments, null, isChrome)
        );
        action.getUserSettings = checkedCall(
            "getUserSettings",
            0,
            true,
            hubFunction("getUserSettings", atMostArguments(`${namespaceName}.getUserSettings`, 0))
        );
        if (namespaceName === "action") action.onUserSettingsChanged = onUserSettingsChanged.event;
        return action;
    }

    const activation = isContentScript ? null : navigatorObject.userActivation;
    const isActive = activation && ObjectGetOwnPropertyDescriptor(ObjectGetPrototypeOf(activation), "isActive").get;

    // Chromium reads the own enumerable properties of sidePanel options, skipping null optional values.
    function panelOptions(name, allowed) {
        const method = `sidePanel.${name}`;
        return atMostArguments(method, 1, args => {
            const options = args[0];
            if (options === null || typeof options !== "object" || ArrayIsArray(options))
                throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
            const keys = checkPropertyNames(options, allowed, "options", method);
            const result = ObjectCreate(null);
            for (let i = 0; i < keys.length; ++i) {
                const value = options[keys[i]];
                if (value != null) result[keys[i]] = value;
            }
            checkActionTarget(result);
            if (
                (result.enabled != null && typeof result.enabled !== "boolean") ||
                (result.path != null && typeof result.path !== "string") ||
                (result.openPanelOnActionClick != null && typeof result.openPanelOnActionClick !== "boolean")
            )
                throw new TypeErrorConstructor(`Incorrect argument types for ${method}.`);
            return [result];
        });
    }

    function buildSidebarAction(isChrome) {
        const hub = hubFunctions("sidebarAction");
        const details = (name, keys = [], normalize = firstArgument) =>
            actionDetails("sidebarAction", name, keys, normalize, isChrome);
        const panelArguments = details("setPanel", ["panel"], args => {
            const { panel, tabId, windowId } = args[0];
            return [{ panel: panel ? resolveExtensionPageURL(panel) : panel, tabId, windowId }];
        });
        const iconArguments = details("setIcon", ["path", "imageData"]);
        const openArguments = atMostArguments(
            "sidebarAction.isOpen",
            1,
            args => {
                const { windowId } = queryObject(args, "sidebarAction.isOpen", ["windowId"], "details");
                if (windowId != null && !NumberIsSafeInteger(windowId))
                    throw new TypeErrorConstructor("Invalid window ID");
                return [{ windowId }];
            },
            isChrome
        );
        const change = name => {
            const changePanel = async () => {
                if (!handlingClick && !call(isActive, activation))
                    throw new ErrorConstructor(`sidebarAction.${name} may only be called from a user input handler`);
                await request("sidebarAction", name, []);
            };
            return promiseFunction(isChrome, atMostArguments(`sidebarAction.${name}`, 0, changePanel, isChrome));
        };
        return {
            getPanel: hub("getPanel", details("getPanel"), null, isChrome),
            setPanel: hub("setPanel", panelArguments, nothing, isChrome),
            getTitle: hub("getTitle", details("getTitle"), null, isChrome),
            setTitle: hub("setTitle", details("setTitle", ["title"]), nothing, isChrome),
            setIcon: promiseFunction(isChrome, async args => {
                const icon = iconArguments(args)[0];
                if (icon.imageData != null) throw new ErrorConstructor("imageData isn't supported yet");
                await request("sidebarAction", "setIcon", [await setIconDetailsForHub(icon)]);
            }),
            isOpen: hub("isOpen", openArguments, null, isChrome),
            open: change("open"),
            close: change("close"),
            toggle: change("toggle"),
        };
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extension/getViews
    // NB: Only the pages of the extension in this process are seen, which are all of them in the browser, as they all
    //     have the process of the extension.
    function getViews(...args) {
        if (args.length === 0 || (args.length === 1 && args[0] == null)) return views(0, -1, -1);
        const { type, tabId, windowId } = {
            __proto__: null,
            ...queryObject(args, "extension.getViews", ["type", "tabId", "windowId"], "fetchProperties"),
        };
        // NB: The types are those of Web::WebExtensions::ExtensionViewType.
        let viewType = 0;
        if (type != null) {
            if (type !== "tab" && type !== "popup" && type !== "sidebar")
                throw new TypeErrorConstructor(`${type} is not a view type`);
            viewType = type === "tab" ? 1 : type === "popup" ? 2 : 4;
        }
        if (tabId != null && !NumberIsSafeInteger(tabId))
            throw new TypeErrorConstructor("The tab ID is not an integer");
        if (windowId != null && !NumberIsSafeInteger(windowId))
            throw new TypeErrorConstructor("The window ID is not an integer");
        // TAB_ID_NONE and WINDOW_ID_NONE ask for any tab or window. WINDOW_ID_CURRENT
        // selects the caller's window. Other negative IDs match no views.
        if (tabId < -1 || windowId < windowIdCurrent) return [];
        return views(viewType, tabId ?? -1, windowId ?? -1);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getContexts
    // NB: As for getViews(), these are the top-level pages of the extension in this process, which are all of them. The
    //     ID of the document of each is its contextId and its documentId.
    function getContexts(args) {
        const keys = [
            "contextIds",
            "contextTypes",
            "documentIds",
            "documentOrigins",
            "documentUrls",
            "frameIds",
            "tabIds",
            "windowIds",
            "incognito",
        ];
        const filter = { __proto__: null, ...queryObject(args, "runtime.getContexts", keys, "filter") };
        const filters = [];
        for (let i = 0; i < keys.length; ++i) {
            const key = keys[i];
            const values = filter[key];
            if (values == null) continue;
            if (key === "incognito") {
                if (typeof values !== "boolean") throw new TypeErrorConstructor("incognito is not a boolean");
                call(ArrayPrototypePush, filters, [key, [values]]);
                continue;
            }
            if (!ArrayIsArray(values)) throw new TypeErrorConstructor(`${key} is not an array`);
            const integer = key === "frameIds" || key === "tabIds" || key === "windowIds";
            const checked = [];
            for (let j = 0; j < values.length; ++j) {
                const value = values[j];
                if (integer ? !NumberIsSafeInteger(value) : typeof value !== "string")
                    throw new TypeErrorConstructor(`${key}.${j} is not ${integer ? "an integer" : "a string"}`);
                if (key === "contextTypes" && !call(ArrayPrototypeIncludes, schemaEnums.runtime.ContextType, value))
                    throw new TypeErrorConstructor(`Invalid context type "${value}"`);
                call(ArrayPrototypePush, checked, value);
            }
            // Each array filters the context property with the corresponding singular name.
            call(ArrayPrototypePush, filters, [call(StringPrototypeSlice, key, 0, -1), checked]);
        }
        // NB: The types are those of Web::WebExtensions::ExtensionViewType.
        const contextTypes = [null, "TAB", "POPUP", "BACKGROUND", "SIDE_PANEL"];
        const documentOrigin = new URLConstructor(bootstrap.baseURL).origin;
        const described = views(0, -1, -1, true);
        const contexts = [];
        for (let i = 0; i < described.length; ++i) {
            const view = described[i];
            const contextType = contextTypes[view[1]];
            const documentId = view[3];
            if (contextType === null) continue;
            const context = {
                contextId: documentId,
                contextType,
                documentId,
                documentOrigin,
                documentUrl: view[0].location.href,
                frameId: 0,
                incognito: bootstrap.incognito === true,
                tabId: view[2],
                windowId: view[4],
            };
            let matches = true;
            for (let j = 0; matches && j < filters.length; ++j)
                matches = call(ArrayPrototypeIncludes, filters[j][1], context[filters[j][0]]);
            if (matches) call(ArrayPrototypePush, contexts, context);
        }
        return contexts;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extension/getBackgroundPage
    function getBackgroundPage() {
        const pages = views(3, -1, -1);
        return pages.length > 0 ? pages[0] : null;
    }

    // The publicSuffix API, whose functions answer at once, as the page has the Public Suffix List itself.
    function publicSuffixQuery(query, hostname, options) {
        if (typeof hostname !== "string") throw new TypeErrorConstructor("The hostname is not a string");
        const result = publicSuffix(query, hostname, options);
        if (result === undefined) throw new ErrorConstructor(`Invalid hostname: ${hostname}`);
        return result;
    }

    const publicSuffixAPI = {
        isKnownSuffix: hostname => publicSuffixQuery(0, hostname, 0),
        getKnownSuffix: hostname => publicSuffixQuery(1, hostname, 0),
        getDomain(hostname, options) {
            let bits = 0;
            if (options !== undefined && options !== null) {
                if (typeof options !== "object") throw new TypeErrorConstructor("The options are not an object");
                const encoding = options.encoding;
                if (encoding !== undefined && encoding !== "punycode" && encoding !== "display")
                    throw new TypeErrorConstructor(`${encoding} is not an encoding`);
                if (options.allowIPAddress === true) bits |= 1;
                if (options.allowPlainSuffix === true) bits |= 2;
                if (options.allowUnknownSuffix === true) bits |= 4;
                if (encoding === "display") bits |= 8;
            }
            return publicSuffixQuery(2, hostname, bits);
        },
    };

    const builtAPIs = [];
    function memberNamesOf(api) {
        const members = new MapConstructor();
        const names = ObjectKeys(api);
        for (let i = 0; i < names.length; ++i) {
            const namespace = api[names[i]];
            if (namespace !== null && typeof namespace === "object")
                call(MapPrototypeSet, members, names[i], ObjectKeys(namespace));
        }
        return members;
    }
    const namespaces = [
        ["browser", false],
        ["chrome", true],
    ];
    for (let i = 0; i < namespaces.length; ++i) {
        const isChrome = namespaces[i][1];
        const api = buildAPI(isChrome);
        builtAPIs[i] = { api, isChrome, names: ObjectKeys(api), members: memberNamesOf(api) };
        ObjectDefineProperty(globalObject, namespaces[i][0], {
            value: api,
            writable: true,
            configurable: true,
        });
    }

    // The permissions of the extension changed, and the API is now built from the bootstrap. A namespace that the page
    // may now use appears, and one that it may no longer use goes away, as other browsers do. The same goes for the
    // members of a namespace that stays, and a function that throws that a permission is missing is replaced as the
    // permission comes or goes. Other members that stay, events with their listeners among them, are kept.
    function permissionsDidChange(newBootstrap) {
        const hadIdlePermission = hasPermission("idle");
        const keys = ObjectKeys(newBootstrap);
        for (let i = 0; i < keys.length; ++i) bootstrap[keys[i]] = newBootstrap[keys[i]];
        // NB: The Hub drops the listeners that need a permission with it, so the page can add them once it is back.
        for (let i = 0; i < forgetHubListeners.length; ++i) {
            if (!hasPermission("webRequest")) forgetHubListeners[i]("webRequest");
            if (!hasPermission("proxy")) forgetHubListeners[i]("proxy");
        }
        // The Hub stops monitoring while the permission is absent, but the page keeps its listeners.
        if (!hadIdlePermission && hasPermission("idle"))
            call(MapPrototypeGet, hubEvents, "idle.onStateChanged").restoreSubscription();
        for (let i = 0; i < builtAPIs.length; ++i) {
            const built = builtAPIs[i];
            const fresh = buildAPI(built.isChrome, built.names);
            // NB: The page may have frozen these objects or put accessors on them that throw. What cannot change is
            //     left as it is, and the other object is still updated.
            try {
                const names = ObjectKeys(fresh);
                for (let j = 0; j < built.names.length; ++j) {
                    if (!call(ArrayPrototypeIncludes, names, built.names[j]))
                        ReflectDeleteProperty(built.api, built.names[j]);
                }
                for (let j = 0; j < names.length; ++j) {
                    if (!call(ArrayPrototypeIncludes, built.names, names[j])) {
                        ReflectSet(built.api, names[j], fresh[names[j]]);
                        continue;
                    }
                    const oldMembers = call(MapPrototypeGet, built.members, names[j]);
                    const freshNamespace = fresh[names[j]];
                    const namespace = built.api[names[j]];
                    if (oldMembers === undefined || freshNamespace === null || typeof freshNamespace !== "object")
                        continue;
                    if (namespace === null || typeof namespace !== "object") continue;
                    const freshMembers = ObjectKeys(freshNamespace);
                    for (let k = 0; k < oldMembers.length; ++k) {
                        if (!call(ArrayPrototypeIncludes, freshMembers, oldMembers[k]))
                            ReflectDeleteProperty(namespace, oldMembers[k]);
                    }
                    for (let k = 0; k < freshMembers.length; ++k) {
                        const member = freshMembers[k];
                        if (!call(ArrayPrototypeIncludes, oldMembers, member)) {
                            ReflectSet(namespace, member, freshNamespace[member]);
                            continue;
                        }
                        const oldIsMissing = call(WeakSetPrototypeHas, missingPermissionFunctions, namespace[member]);
                        const freshIsMissing = call(
                            WeakSetPrototypeHas,
                            missingPermissionFunctions,
                            freshNamespace[member]
                        );
                        if (oldIsMissing !== freshIsMissing) ReflectSet(namespace, member, freshNamespace[member]);
                    }
                }
                built.names = names;
                built.members = memberNamesOf(fresh);
            } catch {}
        }
    }
});
