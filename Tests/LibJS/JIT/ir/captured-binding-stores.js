// Both the var and the simple parameter are initialized before either closure can run.

function outer(parameter) {
    var top = 0;
    function store(value) {
        top = value;
        parameter = value;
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
// CHECK-NOT: LoadEnvironmentBinding
// CHECK-NOT: BranchTaggedNotEquals
// CHECK-COUNT-2: StoreEnvironmentBinding
