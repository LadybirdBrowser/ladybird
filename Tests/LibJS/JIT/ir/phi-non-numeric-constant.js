// The outer loop carries undefined until the first value. Only the inner loop has a numeric accumulator.

function maximum(values) {
    let result;
    for (let i = 0; i < values.length; ++i) {
        let value = values[i];
        if (value == null) continue;
        result = value;
        while (++i < values.length) {
            value = values[i];
            if (value != null && value > result) result = value;
        }
    }
    return result;
}
jit.prepare(maximum);
for (let i = 0; i < 10; ++i) maximum([1.5, 2.5, 3.5]);
jit.compile(maximum);

// CHECK-FUNCTION: maximum
// CHECK-PASS: representation selection
// CHECK-NOT: CheckNumber (#undefined)
// CHECK: loop:
// CHECK: {{v[0-9]+}} = Phi
// CHECK: loop:
// CHECK: :float64 = Phi
