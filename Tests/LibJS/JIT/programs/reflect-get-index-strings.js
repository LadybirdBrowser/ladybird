// Reflect.get of an array with a string key that is an array index reads the element, and with "length" the length,
// like a proxy's get trap that forwards to its target does. Getters get the receiver passed to Reflect.get.

function attempt(f) {
    try {
        return f();
    } catch (error) {
        return error.name;
    }
}
function get(target, key, receiver) {
    return Reflect.get(target, key, receiver);
}
function getOf(target, key) {
    return Reflect.get(target, key);
}
const array = [10, "b", undefined, { c: 3 }];
const proxy = new Proxy(array, {});
for (let i = 0; i < 20; ++i) {
    get(array, "0", proxy);
    get(array, "length", proxy);
    get(array, "1", array);
}
const keys = ["0", "1", "2", "3", "length", "4", "-0", "01", "1.5", "4294967295", "4294967294", "push"];
console.log(keys.map(key => String(get(array, key, proxy))).join());
console.log(keys.map(key => String(getOf(array, key))).join());

// Holes and indices past the end read through the prototype chain.
const holey = [1, , 3];
console.log(get(holey, "1", holey), get(holey, "5", holey), get(holey, "length", holey));
const grown = [];
grown[100] = "x";
console.log(get(grown, "100", grown), get(grown, "50", grown), get(grown, "length", grown));

// Other objects with a "length" or index keys.
console.log(
    getOf({ length: 7, 0: "zero" }, "length"),
    getOf({ length: 7, 0: "zero" }, "0"),
    getOf(new Uint8Array([4, 5]), "1"),
    getOf(new Uint8Array([4, 5]), "length"),
    attempt(() => getOf("text", "length")),
    getOf(new String("abc"), "1"),
    getOf(new String("abc"), "length"),
    getOf(function (a, b) {}, "length")
);

// A getter of an element or of the prototype gets the receiver.
const receiver = { name: "receiver" };
const withGetter = [1, 2];
Object.defineProperty(withGetter, 0, {
    get() {
        return this === receiver ? "receiver" : this === withGetter ? "target" : "other";
    },
});
console.log(get(withGetter, "0", receiver), getOf(withGetter, "0"), get(withGetter, "1", receiver));
const inherited = [, 2];
Object.setPrototypeOf(inherited, {
    get 0() {
        return this === receiver ? "inherited receiver" : "inherited other";
    },
});
console.log(get(inherited, "0", receiver), get(inherited, "length", receiver));

// A non-writable length is the length.
const frozen = Object.freeze([1, 2, 3]);
console.log(get(frozen, "length", proxy), get(frozen, "2", proxy));
