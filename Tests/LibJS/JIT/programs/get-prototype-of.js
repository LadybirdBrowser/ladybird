// Compiled code looks up Object.getPrototypeOf and Reflect.getPrototypeOf of objects through a runtime helper, and
// leaves primitives and proxies to the builtins. What they return must be the interpreter's for values of every kind,
// also when the prototypes of the objects change after the code was compiled.

class A {}
class B extends A {}
const names = new Map([
    [A.prototype, "A"],
    [B.prototype, "B"],
    [Object.prototype, "Object"],
    [Array.prototype, "Array"],
    [Function.prototype, "Function"],
    [String.prototype, "String"],
    [Number.prototype, "Number"],
    [Boolean.prototype, "Boolean"],
    [Symbol.prototype, "Symbol"],
    [BigInt.prototype, "BigInt"],
    [null, "null"],
]);
const show = prototype => names.get(prototype) ?? "other";

function call(f, value) {
    try {
        return show(f(value));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const objectGetPrototypeOf = value => Object.getPrototypeOf(value);
const reflectGetPrototypeOf = value => Reflect.getPrototypeOf(value);
const warmUp = [new A(), new B(), {}, [], Object.create(null), () => {}];

const values = () => [
    new A(),
    new B(),
    {},
    [],
    Object.create(null),
    function () {},
    new Proxy(new A(), {}),
    new Proxy({}, { getPrototypeOf: () => B.prototype }),
    "string",
    1,
    1.5,
    true,
    Symbol(),
    10n,
    null,
    undefined,
];

for (const [name, f] of [
    ["Object", objectGetPrototypeOf],
    ["Reflect", reflectGetPrototypeOf],
]) {
    let warm = 0;
    for (let i = 0; i < 2000; ++i) warm += call(f, warmUp[i % warmUp.length]).length;
    console.log(
        name,
        warm,
        values()
            .map(value => call(f, value))
            .join(" ")
    );
    const changing = new A();
    console.log(name, "before", call(f, changing));
    Object.setPrototypeOf(changing, B.prototype);
    console.log(name, "after", call(f, changing));
    Object.setPrototypeOf(A.prototype, null);
    console.log(name, "A.prototype", call(f, A.prototype));
    Object.setPrototypeOf(A.prototype, Object.prototype);
    console.log(
        name,
        "restored",
        call(f, A.prototype),
        values()
            .map(value => call(f, value))
            .join(" ")
    );
}

// Prototypes that change inside the compiled loop, between two lookups.
function changeInLoop(n) {
    const results = [];
    const flipping = new A();
    for (let i = 0; i < n; ++i) {
        const object = new A();
        const before = Object.getPrototypeOf(object);
        if (i & 1) Object.setPrototypeOf(object, B.prototype);
        else object.__proto__ = Array.prototype;
        const flippedBefore = Reflect.getPrototypeOf(flipping);
        Object.setPrototypeOf(flipping, i % 3 ? B.prototype : null);
        results.push(
            [
                show(before),
                show(Object.getPrototypeOf(object)),
                show(Reflect.getPrototypeOf(object)),
                show(flippedBefore),
                show(Object.getPrototypeOf(flipping)),
            ].join(">")
        );
    }
    return results;
}
let changes = 0;
for (let i = 0; i < 30; ++i) changes += changeInLoop(100).length;
console.log("changes in the loop", changes, changeInLoop(6).join(" "));
