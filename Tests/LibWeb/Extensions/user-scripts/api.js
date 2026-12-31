// The API script of the user scripts: it gives each user script functions of its own, and reports what the user script
// does with them, and what it sees of the user script.
browser.userScripts.onBeforeScript.addListener(script => {
    // NB: The user scripts without metadata are those of another test.
    if (script.metadata === undefined) return;
    const report = line => parent.postMessage({ line }, "*");
    const global = script.global;
    const listeners = new Set();
    report(`onBeforeScript: ${JSON.stringify(script.metadata)} ${global.window === global} ${global.self === global}`);
    script.defineGlobals({
        add: (a, b) => a + b,
        later: value => Promise.resolve({ value, read: () => value }),
        listen(callback) {
            listeners.add(callback);
        },
        unlisten(callback) {
            listeners.delete(callback);
            report(`listeners: ${listeners.size}`);
        },
        nameOf: function () {
            return this.name;
        },
        callBack: callback => callback(script.export({ global, list: [1, 2] })),
        inspect: value => {
            const plain = value instanceof Object && Object.getPrototypeOf(value) === Object.prototype;
            report(`api sees: ${JSON.stringify(value)} ${plain} ${value.nested[1] instanceof Object} ${{}.polluted}`);
        },
        fails: () => {
            throw new Error("hidden");
        },
        probe: () => {
            try {
                global.trap;
            } catch (error) {
                report(`trap: ${error instanceof Error} ${error.message}`);
            }
            try {
                global.proxy;
            } catch (error) {
                report(`proxy: ${error instanceof TypeError}`);
            }
            const object = global.accessorObject;
            report(`accessor object: ${object.y} ${object instanceof Object} ${global.getterRan}`);
            report(`accessor read: ${object.x} ${global.getterRan}`);
        },
        probeBuiltIns: async () => {
            report(`same function: ${global.userFunction === global.userFunction}`);
            global.trapped;
            try {
                global.revoked;
            } catch (error) {
                global.takeError(error);
            }
            report(`JSON.parse: ${global.JSON.parse('{"a":1}').a}`);
            report(`Object.keys: ${global.Object.keys({ x: 1, y: 2 }).join()}`);
            report(`method: ${global.instance.double()}`);
            report(`new Promise: ${await new global.Promise(resolve => resolve(4))}`);
            const settled = await global.userPromise;
            report(`user promise: ${typeof settled.read} ${settled.read()}`);
            report(`holes: ${global.holes.length}`);
            report(`Array.prototype: ${typeof global.Array.prototype.push}`);
            const windowDescriptor = Object.getOwnPropertyDescriptor(global, "window");
            report(`window: ${typeof windowDescriptor.get} ${windowDescriptor.configurable}`);
            const frozen = global.frozen;
            const samePrototype = Object.getPrototypeOf(frozen) === Object.getPrototypeOf(frozen);
            const sameInner = frozen.inner === frozen.inner;
            const isFrozen = Object.isFrozen(frozen);
            report(`frozen: ${isFrozen} ${samePrototype} ${Object.keys(frozen)} ${sameInner} ${frozen.inner.x}`);
            Object.defineProperty(global, "fixed", { value: 1, configurable: false });
            report(`fixed: ${global.fixed} ${Object.getOwnPropertyDescriptor(global, "fixed").configurable}`);
        },
        cycles: () => {
            const cyclic = { name: "c" };
            cyclic.self = cyclic;
            const shared = [1];
            return { cyclic, pair: [shared, shared] };
        },
    });
    Object.defineProperty(global, "setter", {
        set: script.export(callback => {
            delete global.setter;
            report(`setter: ${typeof callback} ${"setter" in global}`);
            callback("from the API script");
        }),
        configurable: true,
    });
    const userScriptEval = global.eval;
    global.evaluate = script.export(code => {
        report(`eval: ${userScriptEval(code)} ${typeof evaluated}`);
    });
});
