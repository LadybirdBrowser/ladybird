// Only the actual initializers and the parameter value need stores.
// Allocation supplies undefined for var and the empty value for let.

function makeCounter() {
    var count = 0;
    return () => ++count;
}
for (let i = 0; i < 10; ++i) makeCounter();
jit.prepare(makeCounter);
for (let i = 0; i < 10; ++i) makeCounter();
jit.compile(makeCounter);

function makeLexicalCounter() {
    let count = 0;
    return () => ++count;
}
for (let i = 0; i < 10; ++i) makeLexicalCounter();
jit.prepare(makeLexicalCounter);
for (let i = 0; i < 10; ++i) makeLexicalCounter();
jit.compile(makeLexicalCounter);

function makeReader(parameter) {
    return () => parameter;
}
for (let i = 0; i < 10; ++i) makeReader(i);
jit.prepare(makeReader);
for (let i = 0; i < 10; ++i) makeReader(i);
jit.compile(makeReader);

// CHECK-FUNCTION: makeCounter
// CHECK-PASS: graph building
// CHECK-NOT: StoreEnvironmentBinding 0 (v{{[0-9]+}}, #undefined)
// CHECK: StoreEnvironmentBinding 0 (v{{[0-9]+}}, #0)
// CHECK-NOT: StoreEnvironmentBinding

// CHECK-FUNCTION: makeLexicalCounter
// CHECK-PASS: graph building
// CHECK: StoreEnvironmentBinding 0 (v{{[0-9]+}}, #0)
// CHECK-NOT: StoreEnvironmentBinding

// CHECK-FUNCTION: makeReader
// CHECK-PASS: graph building
// CHECK: [[PARAMETER:v[0-9]+]] = LoadSlot a0
// CHECK: StoreEnvironmentBinding 0 (v{{[0-9]+}}, [[PARAMETER]])
// CHECK-NOT: StoreEnvironmentBinding
