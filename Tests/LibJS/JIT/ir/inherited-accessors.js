// A getter in the prototype chain of the receiver needs no check while a watchpoint set says that the accessor keeps
// it. Changing the getter, also while the compiled code calls it, invalidates the code, and code compiled after that
// checks for the getter.

class Base {
    get value() {
        if (Base.replacement) {
            const { replacement } = Base;
            Base.replacement = null;
            Object.defineProperty(Base.prototype, "value", { get: replacement });
        }
        return 1;
    }
}
class Derived extends Base {}

function readTwice(object) {
    return object.value + object.value;
}
const object = new Derived();
jit.prepare(readTwice);
for (let i = 0; i < 10; ++i) readTwice(object);
jit.compile(readTwice);
if (readTwice(object) !== 2) throw new Error("wrong value");
Base.replacement = () => 10;
if (readTwice(object) !== 11) throw new Error("the first getter ran twice");
if (readTwice(object) !== 20) throw new Error("the first getter ran after its replacement");

// CHECK-FUNCTION: readTwice
// CHECK-PASS: graph building
// CHECK-COUNT-0: CheckAccessorFunction

function readReplaced(object) {
    return object.value;
}
jit.prepare(readReplaced);
for (let i = 0; i < 10; ++i) readReplaced(object);
jit.compile(readReplaced);
if (readReplaced(object) !== 10) throw new Error("wrong value of the second getter");
Object.defineProperty(Base.prototype, "value", { get: () => 100 });
if (readReplaced(object) !== 100) throw new Error("the second getter ran after its replacement");

// CHECK-FUNCTION: readReplaced
// CHECK-PASS: graph building
// CHECK: CheckAccessorFunction

// The same goes for setters. Changing only the setter invalidates the code that calls it.
class Settable {
    get value() {
        return this.stored;
    }
    set value(value) {
        this.stored = value;
    }
}
class DerivedSettable extends Settable {}

function store(object, value) {
    object.value = value;
}
const settable = new DerivedSettable();
jit.prepare(store);
for (let i = 0; i < 10; ++i) store(settable, i);
jit.compile(store);
store(settable, 1);
if (settable.value !== 1) throw new Error("wrong stored value");
Object.defineProperty(Settable.prototype, "value", {
    set(value) {
        this.stored = value * 10;
    },
});
store(settable, 2);
if (settable.value !== 20) throw new Error("the setter ran after its replacement");

// CHECK-FUNCTION: store
// CHECK-PASS: graph building
// CHECK-COUNT-0: CheckAccessorFunction

// A dictionary prototype can hold a known getter too. Deleting another property can move the getter to a new slot.
const widePrototype = {};
for (let i = 0; i < 256; ++i) widePrototype["p" + i] = i;
Object.defineProperty(widePrototype, "size", Object.getOwnPropertyDescriptor(Map.prototype, "size"));
const map = Object.setPrototypeOf(new Map([[0, "zero"]]), widePrototype);

function readSize(object) {
    return object.size;
}
jit.prepare(readSize);
for (let i = 0; i < 10; ++i) readSize(map);
jit.compile(readSize);
if (readSize(map) !== 1) throw new Error("wrong size");
delete widePrototype.p0;
if (readSize(map) !== 1) throw new Error("lost the getter after a deletion");
Object.defineProperty(widePrototype, "size", { value: 42 });
if (readSize(map) !== 42) throw new Error("called a replaced getter");

// CHECK-FUNCTION: readSize
// CHECK-PASS: graph building
// CHECK: CallIntrinsic MapPrototypeSize
