// Object.prototype.toString answers undefined, null, strings, numbers and booleans without running code where their
// prototypes have no @@toStringTag along their chains. A @@toStringTag that a prototype gets, or a prototype chain
// that runs code, must give what the builtin's steps give.

const objectToString = Object.prototype.toString;
const values = [undefined, null, "", "a", 0, -0, 1.5, NaN, 2 ** 31, true, false, {}, [], () => 1];
const rare = [Symbol("s"), 10n, new String("b"), new Number(2), new Boolean(false)];

function tagOf(value) {
    return objectToString.call(value);
}
for (let i = 0; i < 20; ++i) for (const value of values) tagOf(value);
console.log(values.map(tagOf).join());
console.log(rare.map(tagOf).join());

function strictTagOf(value) {
    "use strict";
    return objectToString.call(value);
}
for (let i = 0; i < 20; ++i) for (const value of values) strictTagOf(value);
console.log(values.map(strictTagOf).join());

// Each change of a prototype meets a function of its own, compiled before it.
function compiledTagOf() {
    const f = new Function("toString", "value", "return toString.call(value);");
    for (let i = 0; i < 20; ++i) for (const value of values) f(objectToString, value);
    return value => f(objectToString, value);
}

const stringTag = compiledTagOf();
String.prototype[Symbol.toStringTag] = "Text";
console.log(stringTag("a"), stringTag(1), stringTag(new String("c")));
delete String.prototype[Symbol.toStringTag];
console.log(stringTag("a"));

const numberTag = compiledTagOf();
Object.defineProperty(Number.prototype, Symbol.toStringTag, {
    get() {
        return "Got " + typeof this;
    },
    configurable: true,
});
console.log(numberTag(1), numberTag(1.5), numberTag("a"));
delete Number.prototype[Symbol.toStringTag];

const booleanTag = compiledTagOf();
Boolean.prototype[Symbol.toStringTag] = 42;
console.log(booleanTag(true), booleanTag(false));
delete Boolean.prototype[Symbol.toStringTag];

const objectTag = compiledTagOf();
Object.prototype[Symbol.toStringTag] = "Everything";
console.log(objectTag("a"), objectTag(1), objectTag(true), objectTag(undefined), objectTag(null));
delete Object.prototype[Symbol.toStringTag];

const proxyTag = compiledTagOf();
const log = [];
Object.setPrototypeOf(
    String.prototype,
    new Proxy(Object.prototype, {
        get(target, key, receiver) {
            log.push(typeof key === "symbol" ? key.description : key);
            return Reflect.get(target, key, receiver);
        },
    })
);
console.log(proxyTag("a"), proxyTag(1), log.join());
Object.setPrototypeOf(String.prototype, Object.prototype);
console.log(proxyTag("a"));

// A wrapper may inherit a tag even before the first change of a prototype.
for (const [value, prototype] of [
    [Symbol("s"), Symbol.prototype],
    [10n, BigInt.prototype],
]) {
    const tag = Symbol.toStringTag;
    const original = Object.getOwnPropertyDescriptor(prototype, tag);
    const convert = compiledTagOf();
    console.log(convert(value));
    Object.defineProperty(prototype, tag, { value: "Changed", writable: true });
    console.log(convert(value));
    prototype[tag] = "Again";
    console.log(convert(value));
    Object.defineProperty(prototype, tag, {
        get() {
            "use strict";
            return typeof this + ":" + String(this.valueOf());
        },
    });
    console.log(convert(value));
    delete prototype[tag];
    console.log(convert(value));
    Object.defineProperty(prototype, tag, original);
    console.log(convert(value));
}
