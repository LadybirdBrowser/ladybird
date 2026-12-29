// A captured variable that no code assigned after its initialization is a
// constant in the closure that captured it, for as long as that stays so.

function makeAdder() {
    let amount = 41;
    return {
        add: function add(x) {
            return x + amount;
        },
        replace(value) {
            amount = value;
        },
    };
}
const { add } = makeAdder();
jit.prepare(add);
for (let i = 0; i < 10; ++i) add(i);
jit.compile(add);

// CHECK-FUNCTION: add
// CHECK-PASS: graph building
// CHECK: AssumeValid
// CHECK-NOT: LoadEnvironmentBinding
// CHECK: Int32Add (v{{[0-9]+}}, #i32:41)
