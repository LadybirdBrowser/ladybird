// REQUIRES: inline-allocation
// Reflect.apply of a known function with a fresh array literal inlines the call of the function, like
// Function.prototype.apply does. Reflect.construct of a constructor it forwarded to is a generic call, which the
// runtime makes by constructing the constructor directly, not a call of the builtin in a native frame.

function add(a, b) {
    return a + b + this.x;
}
const self = { x: 1 };
function applyAdd(n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += Reflect.apply(add, self, [i, 1]);
    return sum;
}
jit.prepare(applyAdd);
applyAdd(30);
jit.compile(applyAdd);
if (applyAdd(3) !== 9) throw new Error("wrong sum");

// CHECK-FUNCTION: applyAdd
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative
// CHECK-NOT: CallSlowPath

class Point {
    constructor(x, y) {
        this.x = x;
        this.y = y;
    }
}
function constructPoints(n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += Reflect.construct(Point, [i, 1]).x;
    return sum;
}
jit.prepare(constructPoints);
constructPoints(30);
jit.compile(constructPoints);
if (constructPoints(4) !== 6) throw new Error("wrong sum");

// CHECK-FUNCTION: constructPoints
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative
// CHECK: CallSlowPath Call
