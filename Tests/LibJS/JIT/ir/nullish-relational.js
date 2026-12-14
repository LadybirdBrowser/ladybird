function positive(x) {
    return x > 0;
}

function nonNegative(x) {
    return 0 <= x;
}

function smaller(x) {
    return x < 1;
}

function atMostNegativeOne(x) {
    return -1 >= x;
}

for (const compare of [positive, nonNegative, smaller, atMostNegativeOne]) {
    jit.prepare(compare);
    for (let i = 0; i < 50; ++i) compare(i % 2 ? i : null);
    jit.compile(compare);
    const matchesZero = compare === nonNegative || compare === smaller;
    if (compare(null) !== matchesZero || compare(undefined)) throw new Error("bad nullish comparison");
    if (compare(0) !== matchesZero || compare(NaN)) throw new Error("bad numeric comparison");
    let calls = 0;
    const value = {
        valueOf() {
            ++calls;
            return 0;
        },
    };
    if (compare(value) !== matchesZero || calls !== 1) throw new Error("bad coercion");
}

// CHECK-FUNCTION: positive
// CHECK-PASS: graph building
// CHECK: BranchNullish

// CHECK-FUNCTION: nonNegative
// CHECK-PASS: graph building
// CHECK: BranchNullish
// CHECK: TaggedEquals
