// Compiled code calls Object.getOwnPropertyNames through a runtime helper that reads the keys from the shape of objects
// whose own keys are those of their shape, and calls the builtin for the rest. What the calls give must be the
// interpreter's, also where a site that saw plain objects gets other kinds later.

function names(object) {
    return Object.getOwnPropertyNames(object);
}
function call(f, ...args) {
    try {
        return f(...args).join(",");
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let count = 0;
for (let i = 0; i < 3000; ++i) count += names(i & 1 ? { a: i } : { b: i, c: 1 }).length;
console.log("warm", count);

const hidden = { z: 1 };
Object.defineProperty(hidden, "hidden", { value: 2 });
hidden[Symbol("s")] = 3;
const deleted = { a: 1, b: 2, c: 3 };
delete deleted.b;
const log = [];
const proxy = new Proxy(
    {},
    {
        ownKeys() {
            log.push("ownKeys");
            return ["p", "q"];
        },
    }
);
const cases = [
    ["hidden and symbol", hidden],
    ["deleted", deleted],
    ["index keys", { b: 1, 1: 2, 0: 3 }],
    ["array", [1, 2]],
    ["function", function f(a) {}],
    ["class", class K {}],
    ["string object", new String("ab")],
    ["string", "ab"],
    ["number", 1],
    ["undefined", undefined],
    ["null", null],
    ["typed array", new Int8Array(2)],
    ["proxy", proxy],
    ["error", new Error("m")],
    ["frozen", Object.freeze({ f: 1 })],
    ["null prototype", Object.assign(Object.create(null), { n: 1 })],
    [
        "arguments",
        (function () {
            return arguments;
        })(1, 2),
    ],
];
for (const [name, value] of cases) console.log(name, call(names, value), log.join(";"));

let again = 0;
for (let i = 0; i < 1000; ++i) again += names({ a: 1, b: i }).length;
console.log("again", again);
