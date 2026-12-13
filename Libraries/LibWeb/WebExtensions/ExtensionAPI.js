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
(function (send, reply, setHandler, bootstrapJSON, globalObject, isContentScript, publicSuffix, views) {
    "use strict";

    const ArrayIsArray = Array.isArray;
    const ArrayPrototypePush = Array.prototype.push;
    const ArrayPrototypeIncludes = Array.prototype.includes;
    const ErrorConstructor = Error;
    const FunctionPrototypeToString = Function.prototype.toString;
    const JSONParse = JSON.parse;
    const JSONStringify = JSON.stringify;
    const MapConstructor = Map;
    const MapPrototypeDelete = Map.prototype.delete;
    const MapPrototypeForEach = Map.prototype.forEach;
    const MapPrototypeGet = Map.prototype.get;
    const MapPrototypeGetSize = Object.getOwnPropertyDescriptor(Map.prototype, "size").get;
    const MapPrototypeHas = Map.prototype.has;
    const MapPrototypeSet = Map.prototype.set;
    const NumberIsInteger = Number.isInteger;
    const NumberMaxSafeInteger = Number.MAX_SAFE_INTEGER;
    const ObjectCreate = Object.create;
    const ObjectDefineProperty = Object.defineProperty;
    const ObjectEntries = Object.entries;
    const ObjectGetOwnPropertyDescriptor = Object.getOwnPropertyDescriptor;
    const ObjectGetPrototypeOf = Object.getPrototypeOf;
    const ObjectFreeze = Object.freeze;
    const ObjectKeys = Object.keys;
    const PromiseConstructor = Promise;
    const PromisePrototypeThen = Promise.prototype.then;
    const ReflectApply = Reflect.apply;
    const StringConstructor = String;
    const StringPrototypeCharCodeAt = String.prototype.charCodeAt;
    const StringPrototypeSlice = String.prototype.slice;
    const StringPrototypeStartsWith = String.prototype.startsWith;
    const StringPrototypeToLowerCase = String.prototype.toLowerCase;
    const StringPrototypeToUpperCase = String.prototype.toUpperCase;
    const TypeErrorConstructor = TypeError;
    const URLConstructor = URL;
    const consoleError = console.error;
    const fetchFunction = globalObject.fetch;
    const createImageBitmapFunction = globalObject.createImageBitmap;
    const OffscreenCanvasConstructor = globalObject.OffscreenCanvas;
    const NumberPrototypeToString = Number.prototype.toString;
    const MathMax = Math.max;
    const MathRound = Math.round;
    const StringPrototypeIndexOf = String.prototype.indexOf;
    const StringPrototypeSplit = String.prototype.split;
    const NumberParseInt = Number.parseInt;
    const reportError = globalObject.reportError;
    const navigatorObject = globalObject.navigator;
    const navigatorGlobalPrivacyControlGetter = ObjectGetOwnPropertyDescriptor(
        ObjectGetPrototypeOf(navigatorObject),
        "globalPrivacyControl"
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
    const manifestJSON = JSONStringify(bootstrap.manifest);
    const messages = new MapConstructor(ObjectEntries(bootstrap.messages));

    // Values cross to the Hub as JSON. A value that JSON cannot carry faithfully, such as a function, makes the
    // whole request fail, rather than arriving as something else. As in JSON, a property that is undefined is left
    // out, and an undefined item of an array becomes null.
    function serialize(value) {
        const json = JSONStringify(value, (key, item) => {
            const type = typeof item;
            if (type === "function" || type === "symbol") throw new TypeErrorConstructor(`A ${type} cannot be sent`);
            return item;
        });
        return json === undefined ? "null" : json;
    }

    // Requests that wait for their response, by ID.
    const pendingRequests = new MapConstructor();

    function request(namespaceName, functionName, args) {
        return requestWithJSON(namespaceName, functionName, () => serialize(args));
    }

    // Sends a request whose arguments the function serializes, or gives serialized already. The promise rejects with
    // what serializing them throws.
    function requestWithJSON(namespaceName, functionName, argumentsJSON) {
        return new PromiseConstructor((resolve, reject) => {
            const json = typeof argumentsJSON === "function" ? argumentsJSON() : argumentsJSON;
            const requestId = send(namespaceName, functionName, json);
            call(MapPrototypeSet, pendingRequests, requestId, { resolve, reject });
        });
    }

    function settleRequest(requestId, error, resultJSON) {
        const pendingRequest = call(MapPrototypeGet, pendingRequests, requestId);
        if (pendingRequest === undefined) return;
        call(MapPrototypeDelete, pendingRequests, requestId);
        if (error !== null) pendingRequest.reject(new ErrorConstructor(error));
        else pendingRequest.resolve(resultJSON === null ? undefined : JSONParse(resultJSON));
    }

    // An event of the API, whose listeners run in the order they were added.
    // NB: The listeners are the keys of a Map, as arrays use built-ins that the page can change, such as their iterator.
    function makeEvent() {
        const listeners = new MapConstructor();
        return {
            // The listeners as they are now, in their order, which listeners that are added or removed later keep.
            snapshot() {
                const snapshot = new MapConstructor();
                call(MapPrototypeForEach, listeners, (value, listener) =>
                    call(MapPrototypeSet, snapshot, listener, true)
                );
                return snapshot;
            },
            event: {
                addListener(listener) {
                    if (typeof listener !== "function")
                        throw new TypeErrorConstructor("The listener must be a function");
                    call(MapPrototypeSet, listeners, listener, true);
                },
                removeListener(listener) {
                    call(MapPrototypeDelete, listeners, listener);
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
    const onInstalled = makeEvent();
    const onStartup = makeEvent();
    const onStorageChanged = makeEvent();
    const onAlarm = makeEvent();
    const onActionClicked = makeEvent();

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows
    // The Hub sends the events of tabs and windows only to the documents that listen to them, by their qualified names.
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
    const windowsEventNames = ["onCreated", "onRemoved", "onFocusChanged"];
    const hubEventNames = [];
    for (let i = 0; i < tabsEventNames.length; ++i)
        call(ArrayPrototypePush, hubEventNames, ["tabs", tabsEventNames[i]]);
    for (let i = 0; i < windowsEventNames.length; ++i)
        call(ArrayPrototypePush, hubEventNames, ["windows", windowsEventNames[i]]);
    const tabsEvents = new MapConstructor();
    for (let i = 0; i < hubEventNames.length; ++i) {
        const namespace = hubEventNames[i][0];
        const eventName = hubEventNames[i][1];
        const tabsEvent = makeEvent();
        const event = tabsEvent.event;
        const tellHub = functionName =>
            call(PromisePrototypeThen, request(namespace, functionName, [eventName]), undefined, error =>
                call(consoleError, console, `${namespace}.${eventName}.${functionName}(): ${errorMessage(error)}`)
            );
        const addListener = event.addListener;
        const removeListener = event.removeListener;
        const hasListeners = event.hasListeners;
        event.addListener = listener => {
            const hadListeners = call(hasListeners, event);
            call(addListener, event, listener);
            if (!hadListeners && call(hasListeners, event)) tellHub("addListener");
        };
        event.removeListener = listener => {
            const hadListeners = call(hasListeners, event);
            call(removeListener, event, listener);
            if (hadListeners && !call(hasListeners, event)) tellHub("removeListener");
        };
        call(MapPrototypeSet, tabsEvents, `${namespace}.${eventName}`, tabsEvent);
    }

    // Calls each listener of the event, made by makeEvent(), with the arguments, a list.
    function dispatchEvent(event, args) {
        call(MapPrototypeForEach, event.snapshot(), (value, listener) => {
            try {
                ReflectApply(listener, undefined, args);
            } catch (exception) {
                report(exception);
            }
        });
    }

    // An event whose listeners the Hub keeps with their filters, each by an ID that this page gives it. The Hub sends
    // the event with the IDs of the listeners that see it, which are found in listenersById. argumentsOf() checks the
    // filter and the options that addListener() takes, and gives the arguments of the request to the Hub for the ID.
    let nextHubListenerId = 1;
    function makeHubEvent(namespaceName, eventName, listenersById, argumentsOf) {
        const ids = new MapConstructor();
        return {
            addListener(listener, filter, options) {
                if (typeof listener !== "function") throw new TypeErrorConstructor("The listener must be a function");
                const argumentsOfId = argumentsOf(filter, options);
                if (call(MapPrototypeHas, ids, listener)) return;
                const id = nextHubListenerId++;
                // NB: The arguments are serialized once, before the listener counts as added, as serializing them runs
                //     code of the extension, which may remove the listener again.
                let argumentsJSON;
                try {
                    argumentsJSON = serialize(argumentsOfId(id));
                } catch (error) {
                    call(consoleError, console, `${namespaceName}.${eventName}.addListener(): ${errorMessage(error)}`);
                    return;
                }
                if (call(MapPrototypeHas, ids, listener)) return;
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

    function makeWebRequestEvent(eventName) {
        return makeHubEvent("webRequest", eventName, webRequestListeners, (filter, extraInfoSpec) => {
            if (filter === null || typeof filter !== "object")
                throw new TypeErrorConstructor("The filter must be an object");
            // NB: The Hub checks the filter and the options. What it can check here, it does at once, as other
            //     browsers check them all at once.
            if (!ArrayIsArray(filter.urls)) throw new TypeErrorConstructor("The filter must have a list of URLs");
            if (extraInfoSpec !== undefined && extraInfoSpec !== null && !ArrayIsArray(extraInfoSpec))
                throw new TypeErrorConstructor("The options of the listener must be a list");
            const options = extraInfoSpec === undefined ? null : extraInfoSpec;
            return id => [eventName, id, filter, options];
        });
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

    function makeWebNavigationEvent(eventName) {
        return makeHubEvent("webNavigation", eventName, webNavigationListeners, filter => {
            if (filter !== undefined && (filter === null || typeof filter !== "object"))
                throw new TypeErrorConstructor("The filter must be an object");
            const urlFilter = filter === undefined ? null : filter;
            return id => [eventName, id, urlFilter];
        });
    }

    // NB: The browser and chrome namespaces share the events, as they do those of webRequest, so that a listener is
    //     added once whichever namespace adds it.
    const webNavigationEvents = {};
    for (let i = 0; i < webNavigationEventNames.length; ++i)
        webNavigationEvents[webNavigationEventNames[i]] = makeWebNavigationEvent(webNavigationEventNames[i]);

    // Calls each listener with the ID, of those that see the event, with its details.
    function dispatchWebNavigationEvent(ids, details) {
        for (let i = 0; i < ids.length; ++i) {
            const listener = call(MapPrototypeGet, webNavigationListeners, ids[i]);
            if (listener === undefined) continue;
            try {
                call(listener, undefined, details);
            } catch (exception) {
                report(exception);
            }
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/BlockingResponse
    // A blocking listener answers with what to do with the request, or with a promise of it. The first answer that
    // cancels the request decides. Each other part of the answer lists what the listeners gave for it, in their order,
    // and the Hub takes the first that is valid. An event without a token wants no answer.
    const blockingResponseParts = ["redirectUrl", "requestHeaders", "responseHeaders"];
    // NB: The Hub reads an answer of up to 4 MiB, which this many UTF-16 code units of JSON never exceed. What a listener
    //     gives for a part that does not fit is left out, and the rest of the answer still counts.
    const maxBlockingResponseLength = 1024 * 1024;
    function dispatchWebRequestEvent(token, ids, details) {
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
                call(MapPrototypeSet, results, i, parts);
            }
            decide();
        };
        for (let i = 0; i < ids.length; ++i) {
            const listener = call(MapPrototypeGet, webRequestListeners, ids[i]);
            if (listener === undefined) continue;
            let response;
            try {
                response = call(listener, undefined, details);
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
    function dispatchStorageChange(changes, areaName) {
        const areaEvent = call(MapPrototypeGet, onStorageAreaChanged, areaName);
        // NB: The listeners are those that there are as the dispatch starts.
        const listeners = onStorageChanged.snapshot();
        const areaListeners = areaEvent === undefined ? new MapConstructor() : areaEvent.snapshot();
        const run = (listener, args) => {
            try {
                ReflectApply(listener, undefined, args);
            } catch (exception) {
                report(exception);
            }
        };
        call(MapPrototypeForEach, listeners, (value, listener) => run(listener, [changes, areaName]));
        call(MapPrototypeForEach, areaListeners, (value, listener) => run(listener, [changes]));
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

    // Sends a request whose arguments are JSON already, and whose answer nothing waits for.
    function requestWithoutAnswer(functionName, argumentsJSON) {
        const promise = new PromiseConstructor((resolve, reject) => {
            const requestId = send("runtime", functionName, argumentsJSON);
            call(MapPrototypeSet, pendingRequests, requestId, { resolve, reject });
        });
        call(PromisePrototypeThen, promise, undefined, () => {});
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
                const messageJSON = serialize(message);
                // NB: Serializing the message runs code of the extension, which may have disconnected the port.
                if (!state.isOpen) throw new ErrorConstructor("Attempt to postMessage on disconnected port");
                // NB: A message that the Hub would refuse is refused here, as nothing tells the sender otherwise.
                // OPTIMIZATION: Only a message that may be too long is measured.
                if (
                    messageJSON.length * 3 > maxPortMessageUTF8Length &&
                    utf8LengthOfJSON(messageJSON) > maxPortMessageUTF8Length
                )
                    throw new ErrorConstructor("The message is too long");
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
    // The Hub never finds the native application, so the port closes once it answers, with the error that each
    // namespace gives.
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
    function checkNativeApplicationName(name, functionName, takesCallbacks) {
        if (takesCallbacks) {
            if (typeof name !== "string") throw new TypeErrorConstructor("The name of the application is not a string");
            return;
        }
        if (typeof name !== "string" || !isWordsBetweenDots(name))
            throw new ErrorConstructor(
                `Type error for parameter application (String "${name}" must match /^\\w+(\\.\\w+)*$/) for runtime.${functionName}.`
            );
    }

    function nativeApplicationError(name, error, takesCallbacks) {
        return takesCallbacks ? errorMessage(error) : `No such native application ${name}`;
    }

    function connectNative(name, takesCallbacks) {
        checkNativeApplicationName(name, "connectNative", takesCallbacks);
        const state = makePort(name, undefined);
        state.setsLastError = takesCallbacks;
        call(PromisePrototypeThen, request("runtime", "connectNative", [name]), undefined, error =>
            didClosePort(state, nativeApplicationError(name, error, takesCallbacks))
        );
        return state.port;
    }

    function sendNativeMessage(args, takesCallbacks) {
        const name = args[0];
        checkNativeApplicationName(name, "sendNativeMessage", takesCallbacks);
        // NB: The message is serialized as for an application, which may throw, but no application gets it.
        serialize(args[1]);
        return call(PromisePrototypeThen, request("runtime", "sendNativeMessage", [name]), undefined, error => {
            throw new ErrorConstructor(nativeApplicationError(name, error, takesCallbacks));
        });
    }

    // runtime.connect() and tabs.connect(), whose arguments the Hub checks.
    function connect(namespaceName, args, name) {
        if (name !== undefined && typeof name !== "string")
            throw new TypeErrorConstructor("The name of the port is not a string");
        const state = makePort(name === undefined ? "" : name, undefined);
        const promise = request(namespaceName, "connect", args);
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
    function connectToExtension(...args) {
        let extensionId = null;
        let connectInfo = null;
        if (typeof args[0] === "string") {
            extensionId = args[0];
            connectInfo = args[1] ?? null;
        } else {
            connectInfo = args[0] ?? null;
        }
        const name = connectInfo === null ? undefined : connectInfo.name;
        return connect("runtime", [extensionId, name === undefined ? null : { name }], name);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/connect
    function connectToTab(tabId, connectInfo) {
        const info = connectInfo ?? null;
        const name = info === null ? undefined : info.name;
        const frameId = info === null ? undefined : info.frameId;
        const documentId = info === null ? undefined : info.documentId;
        return connect("tabs", [tabId, { name, frameId, documentId }], name);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/onConnect
    // NB: The document tells the Hub whether it has listeners, as the opener learns that nothing listens.
    function dispatchConnect(token, id, name, sender) {
        if (call(MapPrototypeGetSize, onConnect.snapshot()) === 0) {
            reply(token, false, false, null, null);
            return;
        }
        const state = makePort(name, sender);
        state.id = id;
        call(MapPrototypeSet, ports, id, state);
        reply(token, true, false, null, null);
        dispatchEvent(onConnect, [state.port]);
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
    function dispatchMessage(token, message, sender) {
        const listeners = onMessage.snapshot();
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
            let responseJSON;
            try {
                responseJSON = response === undefined ? null : serialize(response);
            } catch (error) {
                answer(null, errorMessage(error));
                return;
            }
            answer(responseJSON, null);
        };
        let willAnswer = false;
        call(MapPrototypeForEach, listeners, (value, listener) => {
            let result;
            let then;
            try {
                result = call(listener, undefined, message, sender, sendResponse);
                if (result !== null && typeof result === "object") then = result.then;
            } catch (exception) {
                report(exception);
                return;
            }
            if (result === true) {
                willAnswer = true;
            } else if (typeof then === "function") {
                willAnswer = true;
                // NB: Resolving with the result reads its "then" in a job, where a getter that throws rejects.
                const promise = new PromiseConstructor(resolve => resolve(result));
                call(PromisePrototypeThen, promise, sendResponse, error => answer(null, errorMessage(error)));
            }
        });
        if (!willAnswer && !isAnswered) {
            isAnswered = true;
            reply(token, call(MapPrototypeGetSize, listeners) > 0, false, null, null);
        }
    }

    setHandler((kind, id, text, json) => {
        if (kind === "response") {
            settleRequest(id, text, json);
            return;
        }
        if (kind !== "event") return;
        if (call(StringPrototypeStartsWith, text, "webRequest.")) {
            const idsAndDetails = JSONParse(json);
            dispatchWebRequestEvent(id, idsAndDetails[0], idsAndDetails[1]);
            return;
        }
        if (call(StringPrototypeStartsWith, text, "webNavigation.")) {
            const idsAndDetails = JSONParse(json);
            dispatchWebNavigationEvent(idsAndDetails[0], idsAndDetails[1]);
            return;
        }
        if (text === "runtime.onConnect") {
            const portAndSender = JSONParse(json);
            dispatchConnect(id, portAndSender[0], portAndSender[1], portAndSender[2]);
            return;
        }
        if (text === "runtime.onPortMessage") {
            const portAndMessage = JSONParse(json);
            const state = call(MapPrototypeGet, ports, portAndMessage[0]);
            if (state !== undefined && state.isOpen) dispatchEvent(state.onMessage, [portAndMessage[1], state.port]);
            return;
        }
        if (text === "runtime.onPortDisconnect") {
            const portAndError = JSONParse(json);
            const state = call(MapPrototypeGet, ports, portAndError[0]);
            if (state === undefined) return;
            call(MapPrototypeDelete, ports, portAndError[0]);
            didClosePort(state, portAndError[1]);
            return;
        }
        if (text === "runtime.onInstalled") {
            dispatchEvent(onInstalled, JSONParse(json));
            return;
        }
        if (text === "runtime.onStartup") {
            dispatchEvent(onStartup, []);
            return;
        }
        if (bootstrap.action !== null && text === `${bootstrap.action}.onClicked`) {
            // NB: The Hub asks whether a page listens, to note a click that nothing hears.
            if (id !== 0) reply(id, call(MapPrototypeGetSize, onActionClicked.snapshot()) > 0, false, null, null);
            dispatchEvent(onActionClicked, JSONParse(json));
            return;
        }
        if (text === "alarms.onAlarm") {
            dispatchEvent(onAlarm, JSONParse(json));
            return;
        }
        if (text === "storage.onChanged") {
            const changesAndAreaName = JSONParse(json);
            dispatchStorageChange(changesAndAreaName[0], changesAndAreaName[1]);
            return;
        }
        if (call(StringPrototypeStartsWith, text, "tabs.") || call(StringPrototypeStartsWith, text, "windows.")) {
            const tabsEvent = call(MapPrototypeGet, tabsEvents, text);
            if (tabsEvent !== undefined) dispatchEvent(tabsEvent, JSONParse(json));
            return;
        }
        if (text !== "runtime.onMessage") {
            reply(id, false, false, null, null);
            return;
        }
        const messageAndSender = JSONParse(json);
        dispatchMessage(id, messageAndSender[0], messageAndSender[1]);
    });

    // runtime.lastError is set while a callback of the chrome namespace runs for a call that failed.
    let lastError = null;
    let lastErrorWasChecked = false;

    function callWithLastError(callback, error, args) {
        lastError = error === null ? null : ObjectFreeze({ message: error.message });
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

    // A function that returns the promise that makePromise() makes of its arguments. Functions of the chrome namespace
    // take a callback as their last argument instead, and return nothing.
    function promiseFunction(takesCallback, makePromise) {
        return function (...args) {
            let callback = null;
            if (takesCallback && args.length > 0 && typeof args[args.length - 1] === "function") {
                callback = args[args.length - 1];
                args.length -= 1;
            }
            const promise = makePromise(args);
            if (callback === null) return promise;
            call(
                PromisePrototypeThen,
                promise,
                result => callWithLastError(callback, null, [result]),
                error => callWithLastError(callback, error, [])
            );
        };
    }

    // A function that the Hub runs.
    function asyncFunction(
        namespaceName,
        functionName,
        takesCallback,
        normalizeArguments = args => args,
        normalizeResult = null
    ) {
        return promiseFunction(takesCallback, args => {
            const promise = request(namespaceName, functionName, normalizeArguments(args));
            return normalizeResult === null ? promise : call(PromisePrototypeThen, promise, normalizeResult);
        });
    }

    // A function of a stub, which does nothing in the Hub: its promise settles at once with what the implementation
    // returns for the arguments, or rejects with what it throws.
    function stubFunction(takesCallback, implementation) {
        return promiseFunction(takesCallback, args => new PromiseConstructor(resolve => resolve(implementation(args))));
    }

    // Whether the value can be the options of runtime.sendMessage(): null, undefined, or an object with no other
    // properties than the options.
    function isSendMessageOptions(value) {
        if (value === undefined || value === null) return true;
        if (typeof value !== "object" || ArrayIsArray(value)) return false;
        const keys = ObjectKeys(value);
        for (let i = 0; i < keys.length; ++i) {
            if (keys[i] !== "includeTlsChannelId") return false;
        }
        return true;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendMessage
    // The arguments are ([extensionId,] message [, options]).
    // INTEROP: Of two arguments, the second is the options if it can be, and the first is then the message, as sending
    //          a message to the extension itself is more common than sending options to another one.
    function normalizeSendMessageArguments(args) {
        if (args.length === 1) return [null, args[0], null];
        if (args.length === 2) {
            if (isSendMessageOptions(args[1])) return [null, args[0], args[1]];
            return [args[0], args[1], null];
        }
        if (args.length === 3) return args;
        throw new TypeErrorConstructor("runtime.sendMessage() takes one to three arguments");
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/update
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/reload
    // The arguments are ([tabId,] properties), where the tab is the current one without an ID.
    function normalizeTabArguments(args) {
        if (args.length >= 2 || typeof args[0] === "number") return [args[0] ?? null, args[1] ?? null];
        return [null, args[0] ?? null];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/alarms/create
    // The arguments are ([name,] alarmInfo).
    function normalizeAlarmCreateArguments(args) {
        if (args.length === 1 || (typeof args[0] === "object" && args[0] !== null)) return [null, args[0] ?? null];
        return [args[0] ?? null, args[1] ?? null];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/setZoom
    // The arguments are ([tabId,] value), where the value is a number too.
    function normalizeOptionalTabArguments(args) {
        if (args.length >= 2) return [args[0] ?? null, args[1] ?? null];
        return [null, args[0] ?? null];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/captureVisibleTab
    function refuseCapture() {
        const hosts = bootstrap.permissions.hosts;
        for (let i = 0; i < hosts.length; ++i) {
            if (hosts[i] === "<all_urls>") throw new ErrorConstructor("The browser cannot capture tabs");
        }
        throw new ErrorConstructor("Missing activeTab permission");
    }

    // The arguments of a function that takes one, which the Hub reads as null if it is left out.
    function firstArgument(args) {
        return [args[0] ?? null];
    }

    // What a function that resolves with nothing resolves with, whatever the Hub answers.
    function nothing() {
        return undefined;
    }

    // The Hub answers null for nothing, which these functions resolve with as undefined.
    function undefinedForNull(result) {
        return result === null ? undefined : result;
    }

    function buildAlarms(takesCallbacks) {
        return {
            create: asyncFunction("alarms", "create", takesCallbacks, normalizeAlarmCreateArguments, undefinedForNull),
            get: asyncFunction("alarms", "get", takesCallbacks, firstArgument, undefinedForNull),
            getAll: asyncFunction("alarms", "getAll", takesCallbacks, () => []),
            clear: asyncFunction("alarms", "clear", takesCallbacks, firstArgument),
            clearAll: asyncFunction("alarms", "clearAll", takesCallbacks, () => []),
            onAlarm: onAlarm.event,
        };
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/executeScript
    // The details go to the Hub with func as the source text of a script that calls it with args. The arguments are in
    // the script as the text of their JSON, which it parses, so that no argument is ever part of the source text.
    function scriptInjectionDetails(details) {
        if (typeof details !== "object" || details === null) return details ?? null;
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

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/InjectionResult
    // NB: The Hub gives the message of what the scripts of a frame threw, which its result has as an Error.
    function scriptingResults(results) {
        for (let i = 0; i < results.length; ++i) {
            if (typeof results[i].error === "string") results[i].error = new ErrorConstructor(results[i].error);
        }
        return results;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts
    // NB: The Hub forgets a script that a page registered when the page goes away.
    function buildContentScripts(takesCallbacks) {
        return {
            register: promiseFunction(takesCallbacks, args => {
                const id = request("contentScripts", "register", firstArgument(args));
                return call(PromisePrototypeThen, id, id => {
                    let isUnregistered = false;
                    return {
                        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/contentScripts/RegisteredContentScript/unregister
                        unregister: promiseFunction(takesCallbacks, () => {
                            if (isUnregistered)
                                return new PromiseConstructor((_, reject) =>
                                    reject(new ErrorConstructor("Content script already unregistered"))
                                );
                            return call(PromisePrototypeThen, request("contentScripts", "unregister", [id]), () => {
                                isUnregistered = true;
                            });
                        }),
                    };
                });
            }),
        };
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting
    function buildScripting(takesCallbacks) {
        return {
            executeScript: promiseFunction(takesCallbacks, args => {
                const details = new PromiseConstructor(resolve => resolve(scriptInjectionDetails(args[0])));
                const results = call(PromisePrototypeThen, details, details =>
                    request("scripting", "executeScript", [details])
                );
                return call(PromisePrototypeThen, results, scriptingResults);
            }),
            insertCSS: asyncFunction("scripting", "insertCSS", takesCallbacks, firstArgument, nothing),
            removeCSS: asyncFunction("scripting", "removeCSS", takesCallbacks, firstArgument, nothing),
            registerContentScripts: asyncFunction(
                "scripting",
                "registerContentScripts",
                takesCallbacks,
                firstArgument,
                nothing
            ),
            getRegisteredContentScripts: asyncFunction(
                "scripting",
                "getRegisteredContentScripts",
                takesCallbacks,
                firstArgument
            ),
            updateContentScripts: asyncFunction(
                "scripting",
                "updateContentScripts",
                takesCallbacks,
                firstArgument,
                nothing
            ),
            unregisterContentScripts: asyncFunction(
                "scripting",
                "unregisterContentScripts",
                takesCallbacks,
                firstArgument,
                nothing
            ),
        };
    }

    // The keys of storage.*.get() and storage.*.getBytesInUse(): a key, a list of keys, an object of keys with their
    // defaults, or nothing for every key.
    function normalizeStorageKeysArguments(args) {
        return [args.length === 0 || args[0] === undefined ? null : args[0]];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/get
    // NB: The keys of an object of defaults go to the Hub apart from the defaults, as JSON leaves out a default that
    //     is undefined, but its key still names an item to get.
    function normalizeStorageGetArguments(args) {
        const keys = normalizeStorageKeysArguments(args)[0];
        if (keys === null || typeof keys !== "object" || ArrayIsArray(keys)) return [keys];
        return [ObjectKeys(keys), keys];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/StorageArea/set
    // NB: An item whose value is undefined is left out, as JSON leaves it out of an object.
    function normalizeStorageSetArguments(args) {
        const items = args[0];
        if (items === null || typeof items !== "object" || ArrayIsArray(items))
            throw new TypeErrorConstructor("The items must be an object");
        const copy = ObjectCreate(null);
        const entries = ObjectEntries(items);
        for (let i = 0; i < entries.length; ++i) {
            const value = entries[i][1];
            if (value !== undefined) copy[entries[i][0]] = value;
        }
        return [copy];
    }

    function buildStorage(takesCallbacks) {
        const storage = { onChanged: onStorageChanged.event };
        for (let i = 0; i < storageAreaNames.length; ++i) {
            const areaName = storageAreaNames[i];
            const namespaceName = `storage.${areaName}`;
            const area = {
                get: asyncFunction(namespaceName, "get", takesCallbacks, normalizeStorageGetArguments),
                getBytesInUse: asyncFunction(
                    namespaceName,
                    "getBytesInUse",
                    takesCallbacks,
                    normalizeStorageKeysArguments
                ),
                getKeys: asyncFunction(namespaceName, "getKeys", takesCallbacks, () => []),
                set: asyncFunction(namespaceName, "set", takesCallbacks, normalizeStorageSetArguments),
                remove: asyncFunction(namespaceName, "remove", takesCallbacks, firstArgument),
                clear: asyncFunction(namespaceName, "clear", takesCallbacks, () => []),
                // https://developer.chrome.com/docs/extensions/reference/api/storage#method-StorageArea-setAccessLevel
                // NB: The Hub keeps the level, and refuses the calls of content scripts to an area that is not open to
                //     them, and the call of a content script to set the level.
                setAccessLevel: asyncFunction(
                    namespaceName,
                    "setAccessLevel",
                    takesCallbacks,
                    args => {
                        const options = args[0];
                        const level = options !== null && typeof options === "object" ? options.accessLevel : undefined;
                        if (level !== "TRUSTED_CONTEXTS" && level !== "TRUSTED_AND_UNTRUSTED_CONTEXTS")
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
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/storage/managed
        // NB: A stub. No policy manages the storage of an extension.
        storage.managed = {
            get: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor("Managed storage manifest not found");
            }),
            onChanged: makeEvent().event,
        };
        return storage;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getMessage
    function getMessage(messageName, substitutions) {
        const name = call(StringPrototypeToLowerCase, StringConstructor(messageName));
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
                result += message[i++];
                continue;
            }
            let end = i + 1;
            if (message[end] === "$") {
                while (end < message.length && message[end] === "$") result += message[end++];
            } else if (message[end] >= "1" && message[end] <= "9") {
                let index = 0;
                while (end < message.length && message[end] >= "0" && message[end] <= "9")
                    index = index * 10 + (message[end++] - 0);
                if (index <= list.length) result += StringConstructor(list[index - 1]);
            } else {
                result += "$";
            }
            i = end;
        }
        return result;
    }

    // Whether the manifest asks for the API permission, as the Hub read it.
    function hasPermission(name) {
        const permissions = bootstrap.permissions.api;
        for (let i = 0; i < permissions.length; ++i) {
            if (permissions[i] === name) return true;
        }
        return false;
    }

    // A string of the manifest, which the Hub localized already, or an empty string for any other value.
    // NB: A translation may itself read "__MSG_name__", which is no message to look up again.
    function localizedManifestString(value) {
        return typeof value === "string" ? value : "";
    }

    const windowIdCurrent = -2;

    // The namespaces of extension pages that the browser has no feature for yet. Their functions do nothing and settle
    // at once with what the browser would answer when it has nothing to show, and their events never fire, so that an
    // extension that uses them goes on. Each has only the members that the browsers have, and only with the
    // permission or the key of the manifest that it needs.
    function addStubs(api, takesCallbacks) {
        const manifest = bootstrap.manifest;

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/pageAction
        // NB: A stub, for an extension of Manifest V2 whose toolbar button is its browser_action, and that has a
        //     page_action too. Its page action shows for no tab, so it is never clicked.
        // FIXME: Give such an extension a page action of its own.
        if (
            bootstrap.action === "browserAction" &&
            manifest.page_action !== null &&
            typeof manifest.page_action === "object"
        ) {
            const title =
                localizedManifestString(manifest.page_action.default_title) || localizedManifestString(manifest.name);
            api.pageAction = {
                show: stubFunction(takesCallbacks, nothing),
                hide: stubFunction(takesCallbacks, nothing),
                isShown: stubFunction(takesCallbacks, () => false),
                setTitle: stubFunction(takesCallbacks, nothing),
                getTitle: stubFunction(takesCallbacks, () => title),
                setIcon: stubFunction(takesCallbacks, nothing),
                setPopup: stubFunction(takesCallbacks, nothing),
                getPopup: stubFunction(takesCallbacks, () => ""),
                onClicked: makeEvent().event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/notifications
        // INTEROP: No notification is shown, so each one closes at once, as in a browser on a system that shows none:
        //          onClosed fires for it once the call resolved, and it is never one of the notifications that are
        //          there.
        // FIXME: Show the notifications of extensions as the browser shows those of web pages.
        if (hasPermission("notifications")) {
            let nextNotificationId = 1;
            const onNotificationClosed = makeEvent();
            api.notifications = {
                create: stubFunction(takesCallbacks, args => {
                    const id = typeof args[0] === "string" ? args[0] : `notification-${nextNotificationId++}`;
                    // NB: What waits for the call runs in the job after this one, and the event fires after that.
                    const settled = new PromiseConstructor(resolve => resolve());
                    const afterTheCall = call(PromisePrototypeThen, settled, nothing);
                    call(PromisePrototypeThen, afterTheCall, () => dispatchEvent(onNotificationClosed, [id, true]));
                    return id;
                }),
                update: stubFunction(takesCallbacks, () => false),
                clear: stubFunction(takesCallbacks, () => false),
                getAll: stubFunction(takesCallbacks, () => ({})),
                onClicked: makeEvent().event,
                onButtonClicked: makeEvent().event,
                onClosed: onNotificationClosed.event,
                onShown: makeEvent().event,
                // NB: The browser asks for no permission level, and has no settings for notifications.
                onPermissionLevelChanged: makeEvent().event,
                onShowSettings: makeEvent().event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus
        // NB: A stub. The items are shown in no menu, so none is ever clicked.
        const menuPermissions = ["contextMenus", "menus"];
        for (let i = 0; i < menuPermissions.length; ++i) {
            if (!hasPermission(menuPermissions[i])) continue;
            let nextMenuItemId = 1;
            api[menuPermissions[i]] = {
                ACTION_MENU_TOP_LEVEL_LIMIT: 6,
                // NB: create() returns the ID of the item, and calls its callback once the item is created.
                create(createProperties, callback) {
                    const id =
                        createProperties !== null &&
                        typeof createProperties === "object" &&
                        createProperties.id !== undefined
                            ? createProperties.id
                            : nextMenuItemId++;
                    if (typeof callback === "function") {
                        call(PromisePrototypeThen, new PromiseConstructor(resolve => resolve()), () =>
                            callWithLastError(callback, null, [])
                        );
                    }
                    return id;
                },
                update: stubFunction(takesCallbacks, nothing),
                remove: stubFunction(takesCallbacks, nothing),
                removeAll: stubFunction(takesCallbacks, nothing),
                onClicked: makeEvent().event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/commands
        // NB: A stub. The commands of the manifest have no shortcuts, so none is ever run.
        if (manifest.commands !== null && typeof manifest.commands === "object") {
            const commands = ObjectEntries(manifest.commands);
            api.commands = {
                getAll: stubFunction(takesCallbacks, () => {
                    const result = [];
                    for (let i = 0; i < commands.length; ++i) {
                        const command = commands[i][1];
                        const description = command !== null && typeof command === "object" ? command.description : "";
                        result[i] = {
                            name: commands[i][0],
                            description: localizedManifestString(description),
                            shortcut: "",
                        };
                    }
                    return result;
                }),
                update: stubFunction(takesCallbacks, nothing),
                reset: stubFunction(takesCallbacks, nothing),
                onCommand: makeEvent().event,
                onChanged: makeEvent().event,
            };
        }

        const notSupported = name => () => {
            throw new ErrorConstructor(`${name}() is not supported`);
        };

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/idle
        // NB: A stub. The user is always active.
        if (hasPermission("idle")) {
            api.idle = {
                queryState: stubFunction(takesCallbacks, () => "active"),
                setDetectionInterval: nothing,
                onStateChanged: makeEvent().event,
            };
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/management
        // NB: A stub. The extension sees itself, and nothing else of the extensions.
        const describeSelf = () => ({
            id: bootstrap.id,
            name: localizedManifestString(manifest.name),
            shortName: localizedManifestString(manifest.short_name),
            description: localizedManifestString(manifest.description),
            version: typeof manifest.version === "string" ? manifest.version : "",
            homepageUrl: typeof manifest.homepage_url === "string" ? manifest.homepage_url : "",
            optionsUrl: "",
            enabled: true,
            mayDisable: true,
            type: "extension",
            installType: "development",
            permissions: JSONParse(JSONStringify(bootstrap.permissions.api)),
            hostPermissions: JSONParse(JSONStringify(bootstrap.permissions.hosts)),
        });
        api.management = { getSelf: stubFunction(takesCallbacks, describeSelf) };
        if (hasPermission("management")) {
            api.management.getAll = stubFunction(takesCallbacks, () => [describeSelf()]);
            api.management.get = stubFunction(takesCallbacks, args => {
                if (args[0] !== bootstrap.id) throw new ErrorConstructor(`No such addon ${args[0]}`);
                return describeSelf();
            });
            api.management.setEnabled = stubFunction(takesCallbacks, notSupported("management.setEnabled"));
            api.management.onInstalled = makeEvent().event;
            api.management.onUninstalled = makeEvent().event;
            api.management.onEnabled = makeEvent().event;
            api.management.onDisabled = makeEvent().event;
        }

        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/privacy
        // https://developer.chrome.com/docs/extensions/reference/api/privacy
        // NB: Each setting tells what the browser does, which no extension can change, so set() and clear() resolve
        //     with false.
        if (hasPermission("privacy")) {
            const makeSetting = valueOf => ({
                get: stubFunction(takesCallbacks, () => ({ value: valueOf(), levelOfControl: "not_controllable" })),
                set: stubFunction(takesCallbacks, () => false),
                clear: stubFunction(takesCallbacks, () => false),
                // FIXME: Fire onChange as the user changes the Global Privacy Control setting.
                onChange: makeEvent().event,
            });
            const settingsOf = values => {
                const settings = {};
                const entries = ObjectEntries(values);
                for (let i = 0; i < entries.length; ++i) {
                    const value = entries[i][1];
                    settings[entries[i][0]] = makeSetting(typeof value === "function" ? value : () => value);
                }
                return settings;
            };
            api.privacy = {
                network: settingsOf({
                    // NB: The browser resolves and connects ahead for dns-prefetch, preconnect, and prefetch links.
                    networkPredictionEnabled: true,
                    peerConnectionEnabled: true,
                    // NB: A page that may not capture audio gets mDNS names in place of local addresses.
                    webRTCIPHandlingPolicy: "default",
                    webRTCMultipleRoutesEnabled: true,
                    webRTCNonProxiedUdpEnabled: true,
                    httpsOnlyMode: "never",
                    // NB: The setting that the user chose, which the navigator of this page tells.
                    globalPrivacyControl: () => call(navigatorGlobalPrivacyControlGetter, navigatorObject),
                }),
                services: settingsOf({
                    alternateErrorPagesEnabled: false,
                    autofillAddressEnabled: false,
                    autofillCreditCardEnabled: false,
                    autofillEnabled: false,
                    passwordSavingEnabled: false,
                    safeBrowsingEnabled: false,
                    safeBrowsingExtendedReportingEnabled: false,
                    spellingServiceEnabled: false,
                }),
                websites: settingsOf({
                    // NB: The browser sends no hyperlink auditing pings.
                    hyperlinkAuditingEnabled: false,
                    referrersEnabled: true,
                    // NB: A cookie that a site sets under another site is kept for that other site only.
                    thirdPartyCookiesAllowed: false,
                    doNotTrackEnabled: false,
                    resistFingerprinting: false,
                    firstPartyIsolate: false,
                    topicsEnabled: false,
                    fledgeEnabled: false,
                    adMeasurementEnabled: false,
                    relatedWebsiteSetsEnabled: false,
                }),
            };
        }
    }

    function buildAPI(takesCallbacks) {
        const runtime = {
            id: bootstrap.id,
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getURL
            // INTEROP: The path goes after the base of the extension's URLs, less one leading "/". It never replaces
            //          the base, so that even an absolute URL gives a URL of the extension.
            getURL(path) {
                if (typeof path !== "string") throw new TypeErrorConstructor("The path is not a string");
                if (call(StringPrototypeStartsWith, path, "/")) path = call(StringPrototypeSlice, path, 1);
                return new URLConstructor(bootstrap.baseURL + path).href;
            },
            sendMessage: asyncFunction("runtime", "sendMessage", takesCallbacks, normalizeSendMessageArguments),
            onMessage: onMessage.event,
            getManifest: () => JSONParse(manifestJSON),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getVersion
            getVersion: () => bootstrap.manifest.version,
            connect: connectToExtension,
            onConnect: onConnect.event,
        };
        if (!isContentScript) {
            runtime.getPlatformInfo = asyncFunction("runtime", "getPlatformInfo", takesCallbacks);
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/openOptionsPage
            runtime.openOptionsPage = asyncFunction("runtime", "openOptionsPage", takesCallbacks, () => []);
            runtime.getContexts = stubFunction(takesCallbacks, args => getContexts(args[0]));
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
            runtime.reload = () => requestWithoutAnswer("reload", "[]");
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/setUninstallURL
            // NB: A stub. The browser opens no page as it removes an extension, so the URL is checked, then forgotten.
            runtime.setUninstallURL = stubFunction(takesCallbacks, args => {
                const url = args[0];
                if (url === undefined || url === null || url === "") return undefined;
                if (typeof url !== "string" || url.length > 1023)
                    throw new TypeErrorConstructor("The URL is not a string of at most 1023 characters");
                let protocol = null;
                try {
                    protocol = new URLConstructor(url).protocol;
                } catch {}
                if (protocol !== "http:" && protocol !== "https:") throw new ErrorConstructor(`Invalid URL: "${url}".`);
                return undefined;
            });
            if (bootstrap.nativeMessaging === true) {
                runtime.connectNative = name => connectNative(name, takesCallbacks);
                runtime.sendNativeMessage = promiseFunction(takesCallbacks, args =>
                    sendNativeMessage(args, takesCallbacks)
                );
                // NB: This never fires, as no native application runs to connect.
                runtime.onConnectNative = makeEvent().event;
            }
        }
        const lastErrorDescriptor = {
            get() {
                lastErrorWasChecked = true;
                return lastError === null ? undefined : lastError;
            },
            enumerable: true,
            configurable: true,
        };
        ObjectDefineProperty(runtime, "lastError", lastErrorDescriptor);
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extension
        const extension = { inIncognitoContext: false };
        if (bootstrap.manifest.manifest_version === 2) {
            extension.getURL = runtime.getURL;
            // NB: These never fire, as no extension.sendRequest() reaches the extension.
            extension.onRequest = makeEvent().event;
            extension.onRequestExternal = makeEvent().event;
            ObjectDefineProperty(extension, "lastError", lastErrorDescriptor);
        }
        if (!isContentScript) {
            extension.getViews = getViews;
            extension.getBackgroundPage = getBackgroundPage;
            // NB: The browser runs no extension in private sessions, and none on files.
            extension.isAllowedIncognitoAccess = stubFunction(takesCallbacks, () => false);
            extension.isAllowedFileSchemeAccess = stubFunction(takesCallbacks, () => false);
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getBackgroundPage
            runtime.getBackgroundPage = stubFunction(takesCallbacks, getBackgroundPage);
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getBrowserInfo
        // NB: Only the browser namespace of extension pages has it, as in the browsers that have it at all.
        if (!takesCallbacks && !isContentScript) {
            runtime.getBrowserInfo = () => {
                const info = bootstrap.browserInfo;
                return new PromiseConstructor(resolve =>
                    resolve({ name: info.name, vendor: info.vendor, version: info.version })
                );
            };
        }
        const acceptLanguages = () => {
            const languages = call(navigatorLanguagesGetter, navigatorObject);
            const copy = [];
            for (let i = 0; i < languages.length; ++i) call(ArrayPrototypePush, copy, languages[i]);
            return copy;
        };
        const i18n = {
            getMessage,
            getUILanguage() {
                return bootstrap.uiLanguage;
            },
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getAcceptLanguages
            // NB: These are the languages that the browser asks web servers for, which pages read as navigator.languages.
            getAcceptLanguages: stubFunction(takesCallbacks, acceptLanguages),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getPreferredSystemLanguages
            // NB: The browser takes its languages from the system until the user sets others, and keeps no other
            //     list of the languages of the system.
            getPreferredSystemLanguages: stubFunction(takesCallbacks, acceptLanguages),
        };
        const tabs = {
            TAB_ID_NONE: -1,
            query: asyncFunction("tabs", "query", takesCallbacks, firstArgument),
            get: asyncFunction("tabs", "get", takesCallbacks, firstArgument),
            getCurrent: asyncFunction("tabs", "getCurrent", takesCallbacks, () => []),
            create: asyncFunction("tabs", "create", takesCallbacks, firstArgument),
            update: asyncFunction("tabs", "update", takesCallbacks, normalizeTabArguments),
            remove: asyncFunction("tabs", "remove", takesCallbacks, firstArgument),
            reload: asyncFunction("tabs", "reload", takesCallbacks, normalizeTabArguments),
            discard: asyncFunction("tabs", "discard", takesCallbacks, firstArgument),
            move: asyncFunction("tabs", "move", takesCallbacks, args => [args[0] ?? null, args[1] ?? null]),
            highlight: asyncFunction("tabs", "highlight", takesCallbacks, firstArgument),
            duplicate: asyncFunction("tabs", "duplicate", takesCallbacks, args => [args[0], args[1] ?? null]),
            goBack: asyncFunction("tabs", "goBack", takesCallbacks, firstArgument),
            goForward: asyncFunction("tabs", "goForward", takesCallbacks, firstArgument),
            getZoom: asyncFunction("tabs", "getZoom", takesCallbacks, firstArgument),
            setZoom: asyncFunction("tabs", "setZoom", takesCallbacks, normalizeOptionalTabArguments),
            getZoomSettings: asyncFunction("tabs", "getZoomSettings", takesCallbacks, firstArgument),
            setZoomSettings: asyncFunction("tabs", "setZoomSettings", takesCallbacks, normalizeTabArguments, nothing),
            warmup: asyncFunction("tabs", "warmup", takesCallbacks, firstArgument, nothing),
            detectLanguage: asyncFunction("tabs", "detectLanguage", takesCallbacks, firstArgument),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/captureVisibleTab
            // NB: The browser gives extensions no pictures of pages. Nothing grants activeTab, so an extension without
            //     the permission for every host is refused as one that the user did not invoke.
            captureTab: stubFunction(takesCallbacks, refuseCapture),
            captureVisibleTab: stubFunction(takesCallbacks, refuseCapture),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/toggleReaderMode
            // NB: The browser has no reader mode, so no tab can be placed into it.
            toggleReaderMode: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor("The specified tab cannot be placed into reader mode.");
            }),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/print
            // NB: The browser cannot print a page. print() returns nothing, so it throws to say so.
            print() {
                throw new ErrorConstructor("tabs.print() is not supported");
            },
            printPreview: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor("tabs.printPreview() is not supported");
            }),
            saveAsPDF: stubFunction(takesCallbacks, () => "not_saved"),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/moveInSuccession
            // NB: The browser keeps no successor of a tab, which each tab says with its successorTabId.
            moveInSuccession: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor("tabs.moveInSuccession() is not supported");
            }),
            // NB: The browser has no groups of tabs.
            group: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor("tabs.group() is not supported");
            }),
            ungroup: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor("tabs.ungroup() is not supported");
            }),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/sendMessage
            connect: connectToTab,
            sendMessage: asyncFunction("tabs", "sendMessage", takesCallbacks, args => [
                args[0] ?? null,
                args[1],
                args[2] ?? null,
            ]),
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/insertCSS
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/removeCSS
            executeScript: asyncFunction("tabs", "executeScript", takesCallbacks, normalizeTabArguments),
            insertCSS: asyncFunction("tabs", "insertCSS", takesCallbacks, normalizeTabArguments),
            removeCSS: asyncFunction("tabs", "removeCSS", takesCallbacks, normalizeTabArguments),
        };
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/hide
        // NB: The browser hides no tab, so hide() answers that it hid none.
        if (hasPermission("tabHide")) {
            tabs.hide = stubFunction(takesCallbacks, () => []);
            tabs.show = stubFunction(takesCallbacks, nothing);
        }
        for (let i = 0; i < tabsEventNames.length; ++i)
            tabs[tabsEventNames[i]] = call(MapPrototypeGet, tabsEvents, `tabs.${tabsEventNames[i]}`).event;
        // NB: This never fires: a tab keeps its ID.
        const inertTabsEvents = ["onReplaced"];
        if (bootstrap.manifest.manifest_version === 2)
            call(ArrayPrototypePush, inertTabsEvents, "onActiveChanged", "onHighlightChanged", "onSelectionChanged");
        for (let i = 0; i < inertTabsEvents.length; ++i) tabs[inertTabsEvents[i]] = makeEvent().event;
        const api = { runtime, i18n, extension };
        // NB: Only an extension with the storage permission has the storage API.
        if (bootstrap.storage !== null) api.storage = buildStorage(takesCallbacks);
        if (isContentScript) return api;
        api.tabs = tabs;
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows
        const windowsEvent = name => call(MapPrototypeGet, tabsEvents, `windows.${name}`).event;
        api.windows = {
            WINDOW_ID_NONE: -1,
            WINDOW_ID_CURRENT: windowIdCurrent,
            get: asyncFunction("windows", "get", takesCallbacks, args => [args[0] ?? null, args[1] ?? null]),
            getCurrent: asyncFunction("windows", "getCurrent", takesCallbacks, firstArgument),
            getLastFocused: asyncFunction("windows", "getLastFocused", takesCallbacks, firstArgument),
            getAll: asyncFunction("windows", "getAll", takesCallbacks, firstArgument),
            create: asyncFunction("windows", "create", takesCallbacks, firstArgument),
            update: asyncFunction("windows", "update", takesCallbacks, args => [args[0] ?? null, args[1] ?? null]),
            remove: asyncFunction("windows", "remove", takesCallbacks, firstArgument, nothing),
            onCreated: windowsEvent("onCreated"),
            onRemoved: windowsEvent("onRemoved"),
            onFocusChanged: windowsEvent("onFocusChanged"),
            // NB: The other browser does not tell when a window moves or changes size either.
            onBoundsChanged: makeEvent().event,
        };
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions
        // NB: The permissions of the extension never change, so onAdded and onRemoved never fire.
        api.permissions = {
            contains: asyncFunction("permissions", "contains", takesCallbacks, firstArgument),
            getAll: asyncFunction("permissions", "getAll", takesCallbacks, () => []),
            request: asyncFunction("permissions", "request", takesCallbacks, firstArgument),
            remove: asyncFunction("permissions", "remove", takesCallbacks, firstArgument),
            onAdded: makeEvent().event,
            onRemoved: makeEvent().event,
        };
        // NB: Only an extension with the alarms permission has the alarms API.
        if (bootstrap.alarms === true) api.alarms = buildAlarms(takesCallbacks);
        // NB: Only an extension with the scripting permission has the scripting API.
        if (hasPermission("scripting")) api.scripting = buildScripting(takesCallbacks);
        if (bootstrap.manifest.manifest_version === 2) api.contentScripts = buildContentScripts(takesCallbacks);
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/dns/resolve
        if (hasPermission("dns")) {
            api.dns = {
                resolve: asyncFunction("dns", "resolve", takesCallbacks, args => [args[0], args[1] ?? []]),
            };
        }
        addStubs(api, takesCallbacks);
        // NB: Only an extension with the webNavigation permission has the webNavigation API.
        if (bootstrap.webNavigation === true) {
            const webNavigation = {
                // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getFrame
                getFrame: asyncFunction("webNavigation", "getFrame", takesCallbacks, firstArgument),
                // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getAllFrames
                getAllFrames: asyncFunction("webNavigation", "getAllFrames", takesCallbacks, firstArgument),
            };
            for (let i = 0; i < webNavigationEventNames.length; ++i)
                webNavigation[webNavigationEventNames[i]] = webNavigationEvents[webNavigationEventNames[i]];
            api.webNavigation = webNavigation;
        }
        // NB: Only an extension with the webRequest permission has the webRequest API.
        if (bootstrap.webRequest !== null) {
            const resourceTypes = {};
            const types = bootstrap.webRequest.resourceTypes;
            for (let i = 0; i < types.length; ++i) resourceTypes[call(StringPrototypeToUpperCase, types[i])] = types[i];
            const webRequest = {
                // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/handlerBehaviorChanged
                // NB: No memory cache serves a response to a request that a listener may see, and no cache keeps what a
                //     listener changed, so there is nothing to flush.
                handlerBehaviorChanged: stubFunction(takesCallbacks, nothing),
                MAX_HANDLER_BEHAVIOR_CHANGED_CALLS_PER_10_MINUTES: 20,
                ResourceType: ObjectFreeze(resourceTypes),
            };
            for (let i = 0; i < webRequestEventNames.length; ++i)
                webRequest[webRequestEventNames[i]] = webRequestEvents[webRequestEventNames[i]];
            api.webRequest = webRequest;
        }
        // NB: Only an extension with a toolbar button has the API of the button.
        if (bootstrap.action !== null) api[bootstrap.action] = buildAction(bootstrap.action, takesCallbacks);
        // NB: Only an extension with the publicSuffix permission has the publicSuffix API.
        if (bootstrap.publicSuffix === true) api.publicSuffix = publicSuffixAPI;
        return api;
    }

    // The largest width and height of the images of an icon that the Hub gets, which is twice that of the icons of the
    // toolbar, so that they are sharp on screens of two pixels per point too.
    const MAX_ICON_IMAGE_SIZE = 64;
    const HEX_BYTES = [];
    for (let i = 0; i < 256; ++i) HEX_BYTES[i] = (i < 16 ? "0" : "") + call(NumberPrototypeToString, i, 16);

    // The bitmap of the image at the path, which is a file of the extension, relative to this page.
    async function loadIconBitmap(path) {
        if (typeof path !== "string") throw new TypeErrorConstructor("The path is not a string");
        const url = new URLConstructor(path, globalObject.location.href).href;
        if (!call(StringPrototypeStartsWith, url, bootstrap.baseURL))
            throw new ErrorConstructor("The icon's path is not a file of the extension");
        let response;
        try {
            response = await call(fetchFunction, globalObject, url);
        } catch {
            throw new ErrorConstructor(`The icon ${path} could not be loaded`);
        }
        if (!response.ok) throw new ErrorConstructor(`The icon ${path} could not be loaded`);
        return await call(createImageBitmapFunction, globalObject, await response.blob());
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

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction/ColorValue
    // The details of a setter of a badge color, with a CSS color as the RGBA bytes that the Hub reads. The engine parses
    // the color, as a canvas does its fill style, so that the Hub parses no CSS. A string that is no color goes to the
    // Hub as it is, which refuses it.
    function badgeColorDetailsForHub(args) {
        const details = args[0] ?? null;
        if (details === null || typeof details !== "object" || typeof details.color !== "string") return [details];
        const context = new OffscreenCanvasConstructor(1, 1).getContext("2d");
        context.fillStyle = "#000000";
        context.fillStyle = details.color;
        const serialized = context.fillStyle;
        context.fillStyle = "#ffffff";
        context.fillStyle = details.color;
        if (context.fillStyle !== serialized) return [details];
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
        return [{ tabId: details.tabId ?? null, windowId: details.windowId ?? null, color }];
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browserAction
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/pageAction
    // The API of the extension's toolbar button, whose state the Hub keeps.
    function buildAction(namespaceName, takesCallbacks) {
        const getter = name => asyncFunction(namespaceName, name, takesCallbacks, firstArgument);
        // NB: A setter resolves with nothing.
        const setter = name => asyncFunction(namespaceName, name, takesCallbacks, firstArgument, nothing);
        const action = {
            getTitle: getter("getTitle"),
            setTitle: setter("setTitle"),
            getPopup: getter("getPopup"),
            setPopup: setter("setPopup"),
            setIcon: promiseFunction(takesCallbacks, args =>
                call(
                    PromisePrototypeThen,
                    call(PromisePrototypeThen, setIconDetailsForHub(args[0]), details =>
                        request(namespaceName, "setIcon", [details])
                    ),
                    nothing
                )
            ),
            // NB: Only the user opens the popup of an extension.
            openPopup: stubFunction(takesCallbacks, () => {
                throw new ErrorConstructor(`${namespaceName}.openPopup() is not supported`);
            }),
            onClicked: onActionClicked.event,
        };
        if (namespaceName === "pageAction") {
            action.show = setter("show");
            action.hide = setter("hide");
            action.isShown = getter("isShown");
            return action;
        }
        action.getBadgeText = getter("getBadgeText");
        action.setBadgeText = setter("setBadgeText");
        action.getBadgeBackgroundColor = getter("getBadgeBackgroundColor");
        action.setBadgeBackgroundColor = asyncFunction(
            namespaceName,
            "setBadgeBackgroundColor",
            takesCallbacks,
            badgeColorDetailsForHub,
            nothing
        );
        action.getBadgeTextColor = getter("getBadgeTextColor");
        action.setBadgeTextColor = asyncFunction(
            namespaceName,
            "setBadgeTextColor",
            takesCallbacks,
            badgeColorDetailsForHub,
            nothing
        );
        action.enable = setter("enable");
        action.disable = setter("disable");
        action.isEnabled = getter("isEnabled");
        action.getUserSettings = asyncFunction(namespaceName, "getUserSettings", takesCallbacks, () => []);
        // FIXME: Fire onUserSettingsChanged as the user puts the button in the toolbar or takes it out.
        if (namespaceName === "action") action.onUserSettingsChanged = makeEvent().event;
        return action;
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/extension/getViews
    // NB: Only the pages of the extension in this process are seen, which are all of them in the browser, as they all
    //     have the process of the extension.
    function getViews(fetchProperties) {
        // NB: The types are those of Web::WebExtensions::ExtensionViewType.
        let type = 0;
        let tabId = -1;
        let windowId = -1;
        if (fetchProperties !== undefined && fetchProperties !== null) {
            if (typeof fetchProperties !== "object") throw new TypeErrorConstructor("The properties are not an object");
            const viewType = fetchProperties.type;
            if (viewType !== undefined && viewType !== null) {
                if (viewType !== "tab" && viewType !== "popup")
                    throw new TypeErrorConstructor(`${viewType} is not a view type`);
                type = viewType === "tab" ? 1 : 2;
            }
            const id = fetchProperties.tabId;
            if (id !== undefined && id !== null) {
                if (!NumberIsInteger(id)) throw new TypeErrorConstructor("The tab ID is not an integer");
                // NB: TAB_ID_NONE asks for views of any tab, and no tab has an ID above the largest safe integer.
                if ((id < 0 && id !== -1) || id > NumberMaxSafeInteger) return [];
                tabId = id;
            }
            const window = fetchProperties.windowId;
            if (window !== undefined && window !== null) {
                if (!NumberIsInteger(window)) throw new TypeErrorConstructor("The window ID is not an integer");
                // NB: WINDOW_ID_NONE asks for views of any window, WINDOW_ID_CURRENT for those of the caller's window, and
                //     no window has an ID above the largest safe integer.
                if (window < windowIdCurrent || window > NumberMaxSafeInteger) return [];
                windowId = window;
            }
        }
        return views(type, tabId, windowId);
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/getContexts
    // NB: As for getViews(), these are the top-level pages of the extension in this process, which are all of them. The
    //     ID of the document of each is its contextId and its documentId.
    function getContexts(filter) {
        if (filter === null || typeof filter !== "object")
            throw new TypeErrorConstructor("The filter is not an object");
        const filterKeys = [
            ["contextIds", "contextId"],
            ["contextTypes", "contextType"],
            ["documentIds", "documentId"],
            ["documentOrigins", "documentOrigin"],
            ["documentUrls", "documentUrl"],
            ["frameIds", "frameId"],
            ["tabIds", "tabId"],
            ["windowIds", "windowId"],
        ];
        const filters = [];
        for (let i = 0; i < filterKeys.length; ++i) {
            const values = filter[filterKeys[i][0]];
            if (values === undefined || values === null) continue;
            if (!ArrayIsArray(values)) throw new TypeErrorConstructor(`${filterKeys[i][0]} is not an array`);
            call(ArrayPrototypePush, filters, [filterKeys[i][1], values]);
        }
        const incognito = filter.incognito;
        if (incognito !== undefined && incognito !== null && typeof incognito !== "boolean")
            throw new TypeErrorConstructor("incognito is not a boolean");
        // NB: The types are those of Web::WebExtensions::ExtensionViewType.
        const contextTypes = [null, "TAB", "POPUP", "BACKGROUND"];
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
                incognito: false,
                tabId: view[2],
                windowId: view[4],
            };
            let matches = incognito !== true;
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
            }
            return publicSuffixQuery(2, hostname, bits);
        },
    };

    const namespaces = [
        ["browser", false],
        ["chrome", true],
    ];
    for (let i = 0; i < namespaces.length; ++i) {
        const name = namespaces[i][0];
        const takesCallbacks = namespaces[i][1];
        ObjectDefineProperty(globalObject, name, {
            value: buildAPI(takesCallbacks),
            writable: true,
            configurable: true,
        });
    }
});
