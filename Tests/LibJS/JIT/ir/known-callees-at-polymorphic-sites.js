// REQUIRES: inline-allocation
// A call site that saw several callees, Object.prototype.toString first, takes the paths for known callees where the
// code knows the callee as a constant: the inline or direct call of another function, and the builtin without a branch
// on the callee. With a depth of one, the inlined stringOf() calls Thing.prototype.toString directly.
// OPTIONS: inline-depth=1

function Thing(n) {
    this.n = n;
}
Thing.prototype.toString = function () {
    return "thing " + this.n;
};
function stringOf(value) {
    return value.toString();
}
for (let i = 0; i < 20; ++i) {
    stringOf({});
    stringOf(new Thing(i));
}

function thingString(n) {
    return stringOf(new Thing(n));
}
jit.prepare(Thing.prototype.toString);
jit.prepare(thingString);
for (let i = 0; i < 10; ++i) thingString(i);
jit.compile(thingString);
if (thingString(3) !== "thing 3") throw new Error("wrong string");

// CHECK-FUNCTION: thingString
// CHECK-PASS: graph building
// CHECK-COUNT-1: CallDirect
// CHECK-COUNT-0: BranchTaggedEquals ({{[^,]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-0: CallIntrinsic ObjectPrototypeToString
// CHECK-COUNT-0: CallSlowPath Call
// CHECK-COUNT-0: CallNative

function objectString() {
    return stringOf({});
}
jit.prepare(objectString);
for (let i = 0; i < 10; ++i) objectString();
jit.compile(objectString);
if (objectString() !== "[object Object]") throw new Error("wrong string");

// CHECK-FUNCTION: objectString
// CHECK-PASS: graph building
// CHECK-COUNT-0: BranchTaggedEquals ({{[^,]+}}, #0x{{[0-9a-f]+}})
// CHECK-COUNT-1: CallIntrinsic ObjectPrototypeToString
// CHECK-COUNT-0: CallSlowPath Call
// CHECK-COUNT-0: CallNative

// Calls of constants that are no functions have no callee to know.
function callsConstants() {
    let thrown = 0;
    try {
        undefined();
    } catch {
        ++thrown;
    }
    try {
        1();
    } catch {
        ++thrown;
    }
    return thrown;
}
jit.prepare(callsConstants);
for (let i = 0; i < 10; ++i) callsConstants();
jit.compile(callsConstants);
if (callsConstants() !== 2) throw new Error("constants called");
