// Operands must be evaluated even when the builtin ignores them. Check both targets of a forwarded call.
const root = {};
const leaf = Object.create(root);
let count = 0;
function identity(method, receiver) {
    return method.call(receiver, ++count);
}
function inherits(method, receiver, value) {
    return method.call(receiver, value, ++count);
}
function absent(receiver) {
    return Object.prototype.isPrototypeOf.call(receiver);
}
for (let i = 0; i < 50; ++i) {
    identity(Object.prototype.valueOf, leaf);
    inherits(Object.prototype.isPrototypeOf, root, leaf);
    absent(leaf);
}
console.log(identity(Object.prototype.valueOf, root) === root, count);
console.log(inherits(Object.prototype.isPrototypeOf, root, leaf), count);
console.log(inherits(Object.prototype.isPrototypeOf, null, 0), absent(null));
console.log(inherits(Object.prototype.isPrototypeOf, root, new Proxy({}, { getPrototypeOf: () => root })));
console.log(
    identity(function (a) {
        return this === root && a;
    }, root)
);
console.log(inherits({ call: (x, y, z) => x === root && y === leaf && z }, root, leaf));
for (const value of [false, 0, "hi", 123n, Symbol(), null, undefined]) {
    try {
        const result = identity(Object.prototype.valueOf, value);
        console.log(typeof result, result.valueOf() === value);
    } catch (error) {
        console.log(error.name);
    }
}
console.log(count);
