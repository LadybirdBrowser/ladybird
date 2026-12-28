// A call site that saw several callees also builds the builtin it called last, as its call cache knows it, where the
// callee is that builtin, like the builtin it saw first. So a site whose lookup saw too many shapes to know the method,
// and whose first callee was a function of the page, still reaches the builtin's runtime helper or its inline form. It
// calls other callees, without exits.

function Thing(n) {
    this.n = n;
}
Thing.prototype.valueOf = function () {
    return this.n;
};
Thing.prototype.toString = function () {
    return "thing";
};
Thing.prototype.get = function (key) {
    return key + "!";
};
const shapes = [];
for (let i = 0; i < 12; ++i) shapes.push({ ["key" + i]: i });

// Object.prototype.valueOf, which returns its receiver where that is an object, after a function of the page.
function anyValue(value) {
    return value.valueOf();
}
jit.prepare(anyValue);
anyValue(new Thing(1));
for (let i = 0; i < 24; ++i) anyValue(shapes[i % 12]);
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

// Map.prototype.get after a function of the page, through its runtime helper.
const maps = [];
for (let i = 0; i < 12; ++i) {
    const map = new Map([["a", i]]);
    map["key" + i] = i;
    maps.push(map);
}
function anyGet(map, key) {
    return map.get(key);
}
jit.prepare(anyGet);
anyGet(new Thing(1), "a");
for (let i = 0; i < 24; ++i) anyGet(maps[i % 12], "a");
jit.compile(anyGet);
if (anyGet(maps[3], "a") !== 3 || anyGet(maps[4], "b") !== undefined || anyGet(new Thing(2), "a") !== "a!")
    throw new Error("wrong lookups");
if (jit.exitCount(anyGet) !== 0) throw new Error("other callees exited");

// CHECK-FUNCTION: anyGet
// CHECK-PASS: graph building
// CHECK-COUNT-1: CallSlowPath GetById
// CHECK-COUNT-1: BranchTaggedEquals ({{v[0-9]+}}, #0xfff9{{[0-9a-f]+}})
// CHECK-COUNT-1: CallIntrinsic MapLookup
// CHECK-COUNT-0: CallNative

// Object.prototype.toString and Function.prototype.toString after a function of the page: the one called last.
function anyString(value) {
    return value.toString();
}
jit.prepare(anyString);
anyString(new Thing(1));
for (let i = 0; i < 24; ++i) anyString(shapes[i % 12]);
jit.compile(anyString);
if (anyString(shapes[1]) !== "[object Object]" || anyString(new Thing(1)) !== "thing") throw new Error("wrong strings");

// CHECK-FUNCTION: anyString
// CHECK-PASS: graph building
// CHECK-COUNT-1: CallIntrinsic ObjectPrototypeToString
// CHECK-COUNT-0: CallIntrinsic FunctionPrototypeToString
// CHECK-COUNT-0: CallNative

const functions = [];
for (let i = 0; i < 12; ++i) {
    const f = function () {};
    f["key" + i] = i;
    functions.push(f);
}
function anyFunctionString(value) {
    return value.toString();
}
jit.prepare(anyFunctionString);
anyFunctionString(new Thing(1));
for (let i = 0; i < 24; ++i) anyFunctionString(functions[i % 12]);
jit.compile(anyFunctionString);
if (anyFunctionString(functions[0]) !== "function () {}" || anyFunctionString(new Thing(1)) !== "thing")
    throw new Error("wrong strings");

// CHECK-FUNCTION: anyFunctionString
// CHECK-PASS: graph building
// CHECK-COUNT-1: CallIntrinsic FunctionPrototypeToString
// CHECK-COUNT-0: CallIntrinsic ObjectPrototypeToString
// CHECK-COUNT-0: CallNative

// A site that saw two builtins builds both, the first one first.
function twoBuiltins(value) {
    return value.toString();
}
jit.prepare(twoBuiltins);
for (let i = 0; i < 24; ++i) twoBuiltins(shapes[i % 12]);
for (let i = 0; i < 24; ++i) twoBuiltins(functions[i % 12]);
jit.compile(twoBuiltins);
if (twoBuiltins(shapes[2]) !== "[object Object]" || twoBuiltins(functions[2]) !== "function () {}")
    throw new Error("wrong strings");

// CHECK-FUNCTION: twoBuiltins
// CHECK-PASS: graph building
// CHECK-COUNT-2: BranchTaggedEquals ({{v[0-9]+}}, #0x{{[0-9a-f]+}})
// CHECK: CallIntrinsic ObjectPrototypeToString
// CHECK: CallIntrinsic FunctionPrototypeToString
// CHECK-COUNT-0: CallNative

// A site whose last callee was a function of the page builds only the builtin it saw first.
function builtinFirst(value) {
    return value.valueOf();
}
jit.prepare(builtinFirst);
for (let i = 0; i < 24; ++i) builtinFirst(shapes[i % 12]);
builtinFirst(new Thing(1));
jit.compile(builtinFirst);
if (builtinFirst(shapes[3]) !== shapes[3] || builtinFirst(new Thing(5)) !== 5) throw new Error("wrong values");

// CHECK-FUNCTION: builtinFirst
// CHECK-PASS: frame initialization
// CHECK-COUNT-1: BranchTaggedEquals ({{v[0-9]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-0: BranchObject
// CHECK-COUNT-0: CallNative
