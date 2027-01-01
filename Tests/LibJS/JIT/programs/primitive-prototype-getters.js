// Accessing a primitive's __proto__ can be constant until its prototype chain or the getter changes.
const getter = Object.getOwnPropertyDescriptor(Object.prototype, "__proto__");
const values = [1.5, "abc", false, Symbol(), 13n];
function exercise(value) {
    const prototype = Object.getPrototypeOf(value);
    const read = new Function("x", "return x.__proto__;");
    for (let i = 0; i < 50; ++i) read(value);
    console.log(read(value) === prototype);
    Object.defineProperty(prototype, "__proto__", { value: 42, configurable: true });
    console.log(read(value));
    delete prototype.__proto__;
    console.log(read(value) === prototype);
    Object.setPrototypeOf(prototype, {
        get __proto__() {
            "use strict";
            return typeof this;
        },
    });
    console.log(read(value));
    Object.setPrototypeOf(prototype, Object.prototype);
    console.log(read(value) === prototype);
}
for (const value of values) exercise(value);

function readNumber(x) {
    return x.__proto__;
}
for (let i = 0; i < 50; ++i) readNumber(i);
Object.defineProperty(Object.prototype, "__proto__", {
    get() {
        "use strict";
        return typeof this;
    },
});
console.log(readNumber(3));
Object.defineProperty(Object.prototype, "__proto__", getter);
console.log(readNumber(4) === Number.prototype);
console.log(readNumber({}) === Object.prototype);
try {
    readNumber(null);
} catch (error) {
    console.log(error.name);
}
