// Object.prototype.isPrototypeOf walks the prototype chain of its argument inline.

class A {}
class B extends A {}
const objects = [new A(), new B(), {}, []];
function count(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) if (A.prototype.isPrototypeOf(objects[i & 3])) ++total;
    return total;
}
jit.prepare(count);
count(20);
jit.compile(count);
if (count(8) !== 4) throw new Error("wrong prototype chains");

// CHECK-FUNCTION: count
// CHECK-PASS: frame initialization
// CHECK: HasInPrototypeChain
// CHECK-NOT: CallNative
