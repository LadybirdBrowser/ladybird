// Compiled code allocates the objects of new Object() like those of empty object literals. They must be the objects the
// interpreter makes: plain objects that inherit from Object.prototype, which get properties like objects of literals,
// also when Object.prototype changes and when the global Object is replaced.

const describe = object =>
    [
        Object.getPrototypeOf(object) === Object.prototype,
        Object.keys(object).join("/"),
        JSON.stringify(object),
        Object.isExtensible(object),
        typeof object,
        Array.isArray(object),
    ].join(" ");

function make(i) {
    const object = new Object();
    object.x = i;
    if (i & 1) object.y = i * 2;
    return object;
}
function makeEmpty() {
    return new Object();
}

let sum = 0;
for (let i = 0; i < 2000; ++i) sum += make(i).x + Object.keys(makeEmpty()).length;
console.log("warm", sum, describe(make(3)), describe(makeEmpty()));
const literal = { x: 1 };
console.log("like a literal", Object.keys(Object.assign(make(4), literal)).join());
console.log("distinct", makeEmpty() !== makeEmpty());

let setterCalls = 0;
Object.defineProperty(Object.prototype, "y", {
    set(value) {
        ++setterCalls;
    },
    get() {
        return "inherited";
    },
    configurable: true,
});
console.log("setter", describe(make(5)), make(5).y, setterCalls);
delete Object.prototype.y;
console.log("no setter", describe(make(5)), setterCalls);

const OriginalObject = Object;
globalThis.Object = function () {
    this.replaced = true;
};
console.log("replaced", JSON.stringify(make(6)), JSON.stringify(makeEmpty()));
globalThis.Object = OriginalObject;
console.log("restored", JSON.stringify(make(7)), describe(makeEmpty()));
