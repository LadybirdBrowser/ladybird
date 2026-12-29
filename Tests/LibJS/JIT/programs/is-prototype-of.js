// Compiled code walks the prototype chain inline for Object.prototype.isPrototypeOf. What it returns must be the
// interpreter's for values of every kind, for `this` values that are no objects, for proxies in the chain, and when
// prototypes change after the code was compiled.

class A {}
class B extends A {}
class C {}

function call(f, ...args) {
    try {
        return String(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const isPrototypeOf = (object, value) => object.isPrototypeOf(value);
const isPrototypeOfCall = (object, value) => Object.prototype.isPrototypeOf.call(object, value);
const branch = (object, value) => (object.isPrototypeOf(value) ? 1 : 2);
const reuse = (object, value) => {
    const result = object.isPrototypeOf(value);
    return result ? result : 2;
};

const objects = () => [A.prototype, B.prototype, C.prototype, Object.prototype, Array.prototype, Function.prototype];
const values = () => [
    new A(),
    new B(),
    new C(),
    {},
    [],
    Object.create(null),
    A,
    A.prototype,
    new Proxy(new B(), {}),
    Object.create(new Proxy(new A(), {})),
    1,
    "string",
    null,
    undefined,
];

for (const [name, f] of [
    ["method", isPrototypeOf],
    ["call", isPrototypeOfCall],
    ["branch", branch],
    ["reuse", reuse],
]) {
    let warm = 0;
    for (let i = 0; i < 2000; ++i) warm += call(f, objects()[i % 3], values()[i % 6]).length;
    for (const object of objects())
        console.log(
            name,
            warm,
            values()
                .map(value => call(f, object, value))
                .join(" ")
        );
    console.log(
        name,
        "primitive this",
        [1, "a", null, undefined].map(object => call(isPrototypeOfCall, object, new A())).join(" "),
        [1, "a", null, undefined].map(object => call(isPrototypeOfCall, object, 1)).join(" ")
    );
    const changing = new C();
    console.log(name, "before", call(f, A.prototype, changing));
    Object.setPrototypeOf(changing, B.prototype);
    console.log(name, "after", call(f, A.prototype, changing));
    Object.setPrototypeOf(B.prototype, C.prototype);
    console.log(name, "reparented", call(f, A.prototype, changing), call(f, C.prototype, changing));
    Object.setPrototypeOf(B.prototype, A.prototype);
}
