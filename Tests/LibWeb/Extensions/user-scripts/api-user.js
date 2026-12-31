const report = line => parent.postMessage({ line }, "*");
report(`user script: ${typeof browser} ${add(2, 3)}`);
Object.prototype.polluted = "yes";
inspect({ a: 1, nested: [1, { b: 2 }] });
try {
    fails();
} catch (error) {
    report(`fails: ${error instanceof Error} ${error.message}`);
}
report(`callBack: ${callBack(argument => `${argument.global === globalThis} ${argument.list.length}`)}`);
setter = message => report(`setter called: ${message}`);
report(`after setter: ${typeof setter}`);
evaluate("var evaluated = 7; evaluated * 2");
report(`evaluated: ${typeof evaluated}`);
var getterRan = false;
Object.defineProperty(globalThis, "trap", {
    get() {
        throw new Error("trap");
    },
});
Object.defineProperty(globalThis, "proxy", { get: () => new Proxy({}, {}) });
globalThis.accessorObject = {
    get x() {
        getterRan = true;
        return 1;
    },
    y: 2,
};
probe();
report(`getter ran: ${getterRan}`);
later(5).then(result => {
    report(`later: ${result.value} ${result instanceof Object} ${result.read()}`);
    const callback = () => {};
    listen(callback);
    unlisten(callback);
    report(`this: ${{ name: "n", nameOf }.nameOf()}`);
    globalThis.userFunction = () => 1;
    Object.defineProperty(globalThis, "trapped", {
        get: new Proxy(() => {}, {
            apply(target, self, args) {
                report(`arguments of the user script: ${args instanceof Object}`);
            },
        }),
    });
    const { proxy: revoked, revoke } = Proxy.revocable(() => {}, {});
    revoke();
    Object.defineProperty(globalThis, "revoked", { get: revoked });
    globalThis.takeError = error => report(`error of the user script: ${error instanceof TypeError}`);
    globalThis.instance = new (class {
        constructor() {
            this.n = 2;
        }
        double() {
            return this.n * 2;
        }
    })();
    globalThis.userPromise = Promise.resolve({ read: () => "read" });
    globalThis.holes = new Array(3);
    class Frozen {
        constructor() {
            this.inner = { x: 3 };
        }
    }
    globalThis.frozen = Object.freeze(new Frozen());
    const copied = cycles();
    report(`cycles: ${copied.cyclic.self === copied.cyclic} ${copied.pair[0] === copied.pair[1]}`);
    probeBuiltIns();
});
