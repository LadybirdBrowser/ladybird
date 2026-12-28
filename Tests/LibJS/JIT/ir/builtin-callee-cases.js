// A call whose callee is one of a few methods that a property lookup found for the shapes of its receiver calls the
// builtins among them through their runtime helpers, or builds them inline, like a call site that saw only one of
// them. So does a call site that saw several callees, the first of them such a builtin, for that builtin.

class InternMap extends Map {
    get(key) {
        return super.get(key);
    }
}
function lookup(map, key) {
    return map.get(key);
}
jit.prepare(lookup);
const plain = new Map([["a", 1]]);
const interned = new InternMap([["a", 2]]);
for (let i = 0; i < 10; ++i) {
    lookup(plain, "a");
    lookup(interned, "a");
}
jit.compile(lookup);
if (lookup(plain, "a") !== 1 || lookup(interned, "a") !== 2) throw new Error("wrong map lookups");

// CHECK-FUNCTION: lookup
// CHECK-PASS: graph building
// CHECK: ShapeSwitch
// CHECK-COUNT-2: CallIntrinsic MapLookup
// CHECK-COUNT-0: CallNative

// Object.prototype.toString and Function.prototype.toString next to a method of a class.
function Thing(n) {
    this.n = n;
}
Thing.prototype.toString = function () {
    return "thing";
};
function stringOf(value) {
    return value.toString();
}
jit.prepare(stringOf);
for (let i = 0; i < 10; ++i) {
    stringOf({});
    stringOf(new Thing(i));
    stringOf(function f() {});
}
jit.compile(stringOf);
if (stringOf({}) !== "[object Object]" || stringOf(new Thing(1)) !== "thing") throw new Error("wrong strings");

// CHECK-FUNCTION: stringOf
// CHECK-PASS: graph building
// CHECK: ShapeSwitch
// CHECK-COUNT-1: CallIntrinsic ObjectPrototypeToString
// CHECK-COUNT-1: CallIntrinsic FunctionPrototypeToString
// CHECK-COUNT-0: CallNative

// Cases that are all builtins.
function builtinStringOf(value) {
    return value.toString();
}
jit.prepare(builtinStringOf);
for (let i = 0; i < 10; ++i) {
    builtinStringOf({});
    builtinStringOf(function f() {});
}
jit.compile(builtinStringOf);
if (builtinStringOf({}) !== "[object Object]") throw new Error("wrong string");

// CHECK-FUNCTION: builtinStringOf
// CHECK-PASS: graph building
// CHECK: ShapeSwitch
// CHECK-COUNT-1: CallIntrinsic ObjectPrototypeToString
// CHECK-COUNT-1: CallIntrinsic FunctionPrototypeToString
// CHECK-COUNT-0: CallNative

// Object.prototype.valueOf returns its receiver, which is an object.
Thing.prototype.valueOf = function () {
    return this.n;
};
function valueOf(value) {
    return value.valueOf();
}
jit.prepare(valueOf);
const object = {};
for (let i = 0; i < 10; ++i) {
    valueOf(object);
    valueOf(new Thing(i));
}
jit.compile(valueOf);
if (valueOf(object) !== object || valueOf(new Thing(3)) !== 3) throw new Error("wrong values");

// CHECK-FUNCTION: valueOf
// CHECK-PASS: frame initialization
// CHECK: ShapeSwitch
// CHECK-NOT: CallSlowPath Call
// CHECK-COUNT-0: CallNative

// A site that saw only Object.prototype.valueOf builds it as its receiver after a check that it is an object, and
// takes the slow path for other values.
function ownValue(value) {
    return value.valueOf();
}
jit.prepare(ownValue);
for (let i = 0; i < 10; ++i) ownValue(object);
jit.compile(ownValue);
if (ownValue(object) !== object) throw new Error("wrong value");

// CHECK-FUNCTION: ownValue
// CHECK-PASS: graph building
// CHECK: BranchObject
// CHECK-COUNT-0: CallNative

// A lookup that saw too many shapes knows no methods, but the call site saw Object.prototype.valueOf first, which it
// builds where the callee is that builtin. It calls other callees.
function anyValue(value) {
    return value.valueOf();
}
jit.prepare(anyValue);
const shapes = [];
for (let i = 0; i < 12; ++i) shapes.push({ ["key" + i]: i });
for (let i = 0; i < 24; ++i) {
    anyValue(shapes[i % 12]);
    anyValue(new Thing(i));
}
jit.compile(anyValue);
if (anyValue(shapes[5]) !== shapes[5] || anyValue(new Thing(4)) !== 4) throw new Error("wrong values");
if (jit.exitCount(anyValue) !== 0) throw new Error("other callees exited");
// The lookup saw only objects, so its base is one after a check, which the builtin's receiver then needs no more, and
// another value exits.
if (anyValue(7) !== 7 || jit.exitCount(anyValue) !== 1) throw new Error("a number did not exit");

// CHECK-FUNCTION: anyValue
// CHECK-PASS: frame initialization
// CHECK-COUNT-1: CallSlowPath GetById
// CHECK-COUNT-1: BranchTaggedEquals ({{v[0-9]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-0: BranchObject
// CHECK-COUNT-1: CallSlowPath Call
// CHECK-COUNT-0: CallNative

// Builtins without a runtime helper, like console.assert and Object.isExtensible, which sites that saw only them build
// inline, are no case of a call site that saw them first: the call stays one call.
function Counter() {
    this.count = 0;
}
const counter = new Counter();
function count() {
    ++counter.count;
    return true;
}
function callWith(callee, value) {
    return callee(value);
}
jit.prepare(callWith);
for (let i = 0; i < 10; ++i) {
    callWith(console.assert, true);
    callWith(count, i);
}
jit.compile(callWith);
if (callWith(console.assert, true) !== undefined || callWith(count, 1) !== true) throw new Error("wrong results");

// CHECK-FUNCTION: callWith
// CHECK-PASS: graph building
// CHECK-COUNT-0: BranchTaggedEquals ({{[^,]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-0: CallIntrinsic
// CHECK-COUNT-1: CallSlowPath Call

function askWith(callee, value) {
    return callee(value);
}
jit.prepare(askWith);
for (let i = 0; i < 10; ++i) {
    askWith(Object.isExtensible, object);
    askWith(count, i);
}
jit.compile(askWith);
if (askWith(Object.isExtensible, Object.freeze({})) !== false || askWith(count, 1) !== true)
    throw new Error("wrong results");

// CHECK-FUNCTION: askWith
// CHECK-PASS: graph building
// CHECK-COUNT-0: BranchTaggedEquals ({{[^,]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-0: BranchExtensible
// CHECK-COUNT-1: CallSlowPath Call

// Where the code knows the callee is such a builtin, the call stays one call too, without a branch on the callee.
var isExtensible = Object.isExtensible;
function askObject() {
    return askWith(isExtensible, object);
}
jit.prepare(askObject);
for (let i = 0; i < 10; ++i) askObject();
jit.compile(askObject);
if (askObject() !== true) throw new Error("wrong result");

// CHECK-FUNCTION: askObject
// CHECK-PASS: graph building
// CHECK-COUNT-0: BranchTaggedEquals ({{[^,]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-1: CallSlowPath Call {{@[^ ]+}} (#0x{{[0-9a-f]+}},

// A builtin with a runtime helper that is a lookup, like Object.isFrozen, is the case: where its helper declines, the
// code exits.
function frozenWith(callee, value) {
    return callee(value);
}
jit.prepare(frozenWith);
for (let i = 0; i < 10; ++i) {
    frozenWith(Object.isFrozen, object);
    frozenWith(count, i);
}
jit.compile(frozenWith);
if (frozenWith(Object.isFrozen, Object.freeze({ a: 1 })) !== true || frozenWith(count, 1) !== true)
    throw new Error("wrong results");
if (jit.exitCount(frozenWith) !== 0) throw new Error("exited");

// CHECK-FUNCTION: frozenWith
// CHECK-PASS: graph building
// CHECK-COUNT-1: BranchTaggedEquals ({{[^,]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-1: CallIntrinsic ObjectIsFrozen
// CHECK-COUNT-1: CallSlowPath Call
// CHECK-COUNT-1: Exit SlowPath
