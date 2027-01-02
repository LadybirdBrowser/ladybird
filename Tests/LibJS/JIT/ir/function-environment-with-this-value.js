// A function creates the environment of its closures itself where it needs it.
// Compiled code allocates it in place, with and without a this value.

// REQUIRES: inline-allocation

const object = {
    value: 1,
    withThisValue(a, early) {
        if (early) return 0;
        return () => this.value + a;
    },
    withoutThisValue(a, early) {
        if (early) return 0;
        return () => a;
    },
};
const { withThisValue, withoutThisValue } = object;

jit.prepare(withThisValue);
jit.prepare(withoutThisValue);
for (let i = 0; i < 20; ++i) {
    object.withThisValue(i, i % 2 === 0);
    object.withoutThisValue(i, i % 2 === 0);
}
jit.compile(withThisValue);
jit.compile(withoutThisValue);

// CHECK-FUNCTION: withThisValue
// CHECK-PASS: graph building
// CHECK-NOT: CallSlowPath CreateFunctionEnvironment
// CHECK: AllocateFunctionEnvironment
// CHECK-NOT: CallSlowPath CreateFunctionEnvironment

// CHECK-FUNCTION: withoutThisValue
// CHECK-PASS: graph building
// CHECK-NOT: CallSlowPath CreateFunctionEnvironment
// CHECK: AllocateEnvironment
// CHECK-NOT: CallSlowPath CreateFunctionEnvironment

if (object.withThisValue(2, false)() !== 3) throw new Error("wrong this value or binding");
if (object.withoutThisValue(2, false)() !== 2) throw new Error("wrong binding");
