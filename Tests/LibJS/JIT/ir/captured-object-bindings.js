// A captured binding that held an object is checked against that object, which an uninitialized binding fails as well,
// so neither the read nor the later store needs to check that the binding is initialized.

function makeSwap() {
    function swap(next) {
        const previous = current;
        current = next;
        return previous;
    }
    let current = object;
    return swap;
}
const object = {};
const swap = makeSwap();
jit.prepare(swap);
for (let i = 0; i < 10; ++i) swap(object);
jit.compile(swap);
if (swap(1) !== object || swap(object) !== 1) throw new Error("stale binding");

// CHECK-FUNCTION: swap
// CHECK-PASS: graph building
// CHECK-NOT: CheckInitialized
// CHECK-COUNT-1: CheckValue
// CHECK-PASS: dead code elimination
// CHECK-COUNT-1: LoadEnvironmentBinding
// CHECK-NOT: BranchTaggedNotEquals
// CHECK: StoreEnvironmentBinding
