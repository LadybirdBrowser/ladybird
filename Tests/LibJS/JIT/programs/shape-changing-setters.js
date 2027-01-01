// A setter entry belongs to the receiver shape before the call. A setter can install a property
// that shadows it, change the prototype, or even remove itself.
let calls = 0;
const original = {
    set value(x) {
        ++calls;
        Object.defineProperty(this, "value", { value: x, writable: true });
    },
};
function write(object, value) {
    object.value = value;
    return object.value;
}
for (let i = 0; i < 50; ++i) {
    const o = Object.create(original);
    if (write(o, i) !== i || write(o, -1) !== -1) throw new Error("wrong own value");
}
console.log(calls);

Object.defineProperty(original, "value", {
    set(x) {
        ++calls;
        delete original.value;
        Object.setPrototypeOf(this, { value: x + 1 });
    },
});
console.log(write(Object.create(original), 7), calls);
console.log(write(Object.create(original), 42), calls);

const first = { flag: 1 };
const second = { flag: 2 };
function change(proto) {
    const o = { a: 1 };
    o.__proto__ = proto;
    return o;
}
for (let i = 0; i < 50; ++i) change(first);
console.log(change(second).flag, change(first).flag, Object.getPrototypeOf(change(null)) === null);
const before = Object.getOwnPropertyDescriptor(Object.prototype, "__proto__");
try {
    Object.defineProperty(Object.prototype, "__proto__", {
        set(value) {
            ++calls;
            this.flag = value.flag + 10;
        },
    });
    console.log(change(second).flag, calls);
} finally {
    Object.defineProperty(Object.prototype, "__proto__", before);
}
console.log(change(second).flag, calls);

let inner;
const reentrant = {
    set value(x) {
        this.stored = x;
        if (x > 0) write(inner, 0);
    },
};
for (let i = 1; i <= 50; ++i) {
    inner = Object.create(reentrant);
    const outer = Object.create(reentrant);
    write(outer, i);
    if (inner.stored !== 0 || outer.stored !== i) throw new Error("recursive write");
}
console.log(inner.stored);
