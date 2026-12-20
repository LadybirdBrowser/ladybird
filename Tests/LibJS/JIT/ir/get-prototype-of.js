// Object.getPrototypeOf and Reflect.getPrototypeOf look up the prototype through a runtime helper, without a native
// frame, and exit where the helper declines.

class A {}
const objects = [new A(), {}, []];
function count(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) {
        const object = objects[i % 3];
        if (Object.getPrototypeOf(object) === A.prototype) ++total;
        if (Reflect.getPrototypeOf(object) === Array.prototype) total += 2;
    }
    return total;
}
jit.prepare(count);
count(30);
jit.compile(count);
if (count(6) !== 6) throw new Error("wrong prototypes");

// CHECK-FUNCTION: count
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic GetPrototypeOf
// CHECK: CallIntrinsic GetPrototypeOf
// CHECK-NOT: CallNative
