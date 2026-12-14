// All closures share the layout. Stores only check that the binding has been initialized.

function outer() {
    var top = 0;
    function store(value) {
        top = value;
    }
    return store;
}
const store = outer();
const other = outer();
jit.prepare(store);
for (let i = 0; i < 10; ++i) {
    store(i);
    other(i);
}
jit.compile(store);

// CHECK-FUNCTION: store
// CHECK-PASS: graph building
// CHECK: LoadEnvironmentBinding
// CHECK: BranchTaggedNotEquals
// CHECK: StoreEnvironmentBinding
