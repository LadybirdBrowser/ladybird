// Compiled code makes the proxies of `new Proxy(target, handler)` through a runtime helper, and leaves targets and
// handlers that are no objects to the constructor, which throws. The proxies must behave like the interpreter's, also
// when the Proxy global is replaced inside the compiled loop.

const log = [];
const handler = {
    get(target, key) {
        log.push("get " + String(key));
        return Reflect.get(target, key);
    },
};
function f(a) {
    return a + 1;
}
class C {
    constructor(x) {
        this.x = x;
    }
}
const revocable = Proxy.revocable({}, {});
revocable.revoke();
const pairs = [
    [{ y: 1 }, handler],
    [{ y: 2 }, {}],
    [[1, 2], handler],
    [f, {}],
    [C, {}],
    [revocable.proxy, {}],
    [new Proxy({ y: 3 }, handler), handler],
    [{}, f],
    [1, handler],
    [{}, null],
    [undefined, undefined],
    ["s", {}],
];

function show(value) {
    if (value === undefined) return "undefined";
    if (typeof value === "function") return "function";
    if (typeof value === "object" && value !== null) return "object";
    return String(value);
}

function attempt(f) {
    try {
        return f();
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function make(target, handler) {
    return new Proxy(target, handler, "extra");
}

function use(proxy) {
    const results = [typeof proxy, attempt(() => show(proxy.y))];
    if (typeof proxy === "function") {
        results.push(attempt(() => show(proxy(1))));
        results.push(attempt(() => show(new proxy(2).x)));
    }
    results.push(attempt(() => Array.isArray(proxy)));
    return results.join(" ");
}

for (let round = 0; round < 3; ++round) {
    for (const [target, handler] of pairs) {
        log.length = 0;
        const result = attempt(() => use(make(target, handler)));
        console.log(result, log.join(","));
    }
    console.log(attempt(() => Proxy({}, {})));
}

function loop(n) {
    let count = 0;
    for (let i = 0; i < n; ++i) if (new Proxy({ y: i }, {}).y === i) ++count;
    return count;
}
for (let round = 0; round < 50; ++round) loop(4);
const OriginalProxy = Proxy;
globalThis.Proxy = function (target) {
    return { y: -1 };
};
console.log(loop(3));
globalThis.Proxy = OriginalProxy;
console.log(loop(3));
