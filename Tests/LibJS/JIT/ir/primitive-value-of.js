// Number.prototype.valueOf and Boolean.prototype.valueOf of a primitive of their kind return it, which the code takes
// after branches on its kind. Other receivers, like wrapper objects, go to a cold block that makes the call. A site
// that saw several callees builds them like other builtins that return their receiver.

function numberValue(n) {
    return n.valueOf();
}
jit.prepare(numberValue);
for (let i = 0; i < 10; ++i) numberValue(i % 2 ? i : i + 0.5);
jit.compile(numberValue);
if (numberValue(3) !== 3 || numberValue(-0.5) !== -0.5 || numberValue(new Number(9)) !== 9)
    throw new Error("wrong numbers");

// CHECK-FUNCTION: numberValue
// CHECK-PASS: graph building
// CHECK-COUNT-1: BranchInt32Value
// CHECK-COUNT-1: BranchDouble
// CHECK-COUNT-1: CallSlowPath Call
// CHECK-COUNT-0: CallNative

function booleanValue(b) {
    return b.valueOf();
}
jit.prepare(booleanValue);
for (let i = 0; i < 10; ++i) booleanValue(i % 2 === 0);
jit.compile(booleanValue);
if (booleanValue(true) !== true || booleanValue(new Boolean(false)) !== false) throw new Error("wrong booleans");

// CHECK-FUNCTION: booleanValue
// CHECK-PASS: graph building
// CHECK-COUNT-1: BranchInt32OrBoolean
// CHECK-COUNT-1: BranchInt32Value
// CHECK-COUNT-1: CallSlowPath Call
// CHECK-COUNT-0: CallNative

// Number.prototype.valueOf first, then String.prototype.valueOf and Object.prototype.valueOf, at one site.
const shapes = [];
for (let i = 0; i < 12; ++i) shapes.push({ ["key" + i]: i });
function anyValue(value) {
    return value.valueOf();
}
jit.prepare(anyValue);
anyValue(1);
anyValue("a");
for (let i = 0; i < 24; ++i) anyValue(shapes[i % 12]);
jit.compile(anyValue);
if (anyValue(5) !== 5 || anyValue(2.5) !== 2.5 || anyValue("b") !== "b" || anyValue(shapes[3]) !== shapes[3])
    throw new Error("wrong values");
if (jit.exitCount(anyValue) !== 0) throw new Error("other callees exited");

// CHECK-FUNCTION: anyValue
// CHECK-PASS: graph building
// CHECK-COUNT-1: BranchInt32Value
// CHECK-COUNT-1: BranchDouble
// CHECK-COUNT-1: BranchObject
// CHECK-COUNT-0: CallNative

console.log(numberValue(1.5), booleanValue(false), anyValue(4));
