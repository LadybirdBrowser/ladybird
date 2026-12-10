// The API surface script of WebExtensions. It runs in each extension page before any script of the extension, and
// builds the `browser` and `chrome` objects. See ExtensionAPI.h for the native functions that it gets, which it keeps
// to itself.
//
// It runs in the same realm as the extension's own scripts, which can therefore change what it builds. That breaks
// only the extension itself, as the Hub checks everything that the page sends it. It keeps the built-in functions that
// it uses from before they can change, so that an extension that changes them for its own reasons still works.
// It gets the global object itself, as globalThis can be the WindowProxy of the document before this one while the
// document is created.
(function (send, setHandler, bootstrapJSON, globalObject) {
    "use strict";

    const ArrayIsArray = Array.isArray;
    const ErrorConstructor = Error;
    const JSONParse = JSON.parse;
    const JSONStringify = JSON.stringify;
    const MapConstructor = Map;
    const MapPrototypeDelete = Map.prototype.delete;
    const MapPrototypeGet = Map.prototype.get;
    const MapPrototypeSet = Map.prototype.set;
    const ObjectDefineProperty = Object.defineProperty;
    const ObjectEntries = Object.entries;
    const ObjectFreeze = Object.freeze;
    const PromiseConstructor = Promise;
    const PromisePrototypeThen = Promise.prototype.then;
    const ReflectApply = Reflect.apply;
    const RegExpPrototypeSymbolReplace = RegExp.prototype[Symbol.replace];
    const StringConstructor = String;
    const StringPrototypeToLowerCase = String.prototype.toLowerCase;
    const TypeErrorConstructor = TypeError;
    const URLConstructor = URL;
    const consoleError = console.error;
    const reportError = globalObject.reportError;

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
    // whole request fail, rather than arriving as something else.
    function serialize(value) {
        const json = JSONStringify(value, (key, item) => {
            const type = typeof item;
            if (type === "function" || type === "symbol") throw new TypeErrorConstructor(`A ${type} cannot be sent`);
            return item === undefined ? null : item;
        });
        return json === undefined ? "null" : json;
    }

    // Requests that wait for their response, by ID.
    const pendingRequests = new MapConstructor();

    function request(namespaceName, functionName, args) {
        return new PromiseConstructor((resolve, reject) => {
            const requestId = send(namespaceName, functionName, serialize(args));
            call(MapPrototypeSet, pendingRequests, requestId, { resolve, reject });
        });
    }

    setHandler((kind, id, error, resultJSON) => {
        if (kind !== "response") return;
        const pendingRequest = call(MapPrototypeGet, pendingRequests, id);
        if (pendingRequest === undefined) return;
        call(MapPrototypeDelete, pendingRequests, id);
        if (error !== null) pendingRequest.reject(new ErrorConstructor(error));
        else pendingRequest.resolve(resultJSON === null ? undefined : JSONParse(resultJSON));
    });

    // runtime.lastError is set while a callback of the chrome namespace runs for a call that failed.
    let lastError = null;
    let lastErrorWasChecked = false;

    function callWithLastError(callback, error, args) {
        lastError = error === null ? null : ObjectFreeze({ message: error.message });
        lastErrorWasChecked = false;
        try {
            call(callback, undefined, ...args);
        } catch (exception) {
            report(exception);
        } finally {
            if (lastError !== null && !lastErrorWasChecked)
                call(consoleError, console, `Unchecked runtime.lastError: ${lastError.message}`);
            lastError = null;
        }
    }

    // A function that the Hub runs. Functions of the chrome namespace take a callback as their last argument, and
    // return a promise without one.
    function asyncFunction(namespaceName, functionName, takesCallback) {
        return function (...args) {
            let callback = null;
            if (takesCallback && args.length > 0 && typeof args[args.length - 1] === "function") callback = args.pop();
            const promise = request(namespaceName, functionName, args);
            if (callback === null) return promise;
            call(
                PromisePrototypeThen,
                promise,
                result => callWithLastError(callback, null, [result]),
                error => callWithLastError(callback, error, [])
            );
        };
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/i18n/getMessage
    function getMessage(messageName, substitutions) {
        const name = call(StringPrototypeToLowerCase, StringConstructor(messageName));
        const message = call(MapPrototypeGet, messages, name);
        if (message === undefined) return "";
        let list = [];
        if (ArrayIsArray(substitutions)) list = substitutions;
        else if (substitutions !== undefined && substitutions !== null) list = [substitutions];
        return call(RegExpPrototypeSymbolReplace, /\$([1-9][0-9]*)|\$(\$+)/g, message, (match, index, dollars) => {
            if (index === undefined) return dollars;
            return index <= list.length ? StringConstructor(list[index - 1]) : "";
        });
    }

    function buildAPI(takesCallbacks) {
        const runtime = {
            id: bootstrap.id,
            getURL(path) {
                return new URLConstructor(StringConstructor(path), bootstrap.baseURL).href;
            },
            getManifest() {
                return JSONParse(manifestJSON);
            },
            getPlatformInfo: asyncFunction("runtime", "getPlatformInfo", takesCallbacks),
        };
        ObjectDefineProperty(runtime, "lastError", {
            get() {
                lastErrorWasChecked = true;
                return lastError === null ? undefined : lastError;
            },
            enumerable: true,
            configurable: true,
        });
        const i18n = {
            getMessage,
            getUILanguage() {
                return bootstrap.uiLanguage;
            },
        };
        return { runtime, i18n };
    }

    for (const [name, takesCallbacks] of [
        ["browser", false],
        ["chrome", true],
    ]) {
        ObjectDefineProperty(globalObject, name, {
            value: buildAPI(takesCallbacks),
            writable: true,
            configurable: true,
        });
    }
});
