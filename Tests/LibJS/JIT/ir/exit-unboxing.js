// Frame states take int32 values unboxed where only exits read their boxings, so that the boxings go away. The builder
// boxes the sum for the loop phi it flows into, and once representation selection unboxes the phi, only the exit of
// the increment after it reads the boxing.

function sumElements(array, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        const next = sum + array[i];
        sum = next;
    }
    return sum;
}
jit.prepare(sumElements);
for (let i = 0; i < 10; ++i) sumElements([1, 2, 3, 4], 4);
jit.compile(sumElements);

// CHECK-FUNCTION: sumElements
// CHECK-PASS: loop invariant code motion
// CHECK: [[SUM:v[0-9]+]]:int32 = Int32Add
// CHECK-NEXT: [[BOXED:v[0-9]+]] = BoxInt32 ([[SUM]])
// CHECK: at {l0=[[BOXED]], l1={{v[0-9]+}}}
// CHECK-PASS: exit unboxing
// CHECK: at {l0=[[SUM]], l1={{v[0-9]+}}}
// CHECK-PASS: dead code elimination
// CHECK-NOT: = BoxInt32 ([[SUM]])
// CHECK: frame states:

// An increment or decrement can only overflow at one endpoint.
function advance(x, delta) {
    x |= 0;
    do {
        ++x;
    } while (--delta > 0);
    return x;
}
jit.prepare(advance);
for (let i = 0; i < 16; ++i) advance(i, 4);
jit.compile(advance);
if (advance(2147483645, 4) !== 2147483649) throw new Error("increment overflow");

// CHECK-FUNCTION: advance
// CHECK-PASS: exit unboxing
// CHECK: Int32Add ({{v[0-9]+}}, #i32:1) [[[UP:fs[0-9]+]]]
// CHECK: Int32Sub ({{v[0-9]+}}, #i32:1) [[[DOWN:fs[0-9]+]]]
// CHECK: [[UP]]: pc {{[0-9]+}} at {a0=#2147483647
// CHECK: [[DOWN]]: pc {{[0-9]+}} at {a1=#-2147483648

// The tag check and the arithmetic initially share a frame state.
// Only an overflow proves what the property held.
function nextValue(object) {
    return object.x + 1;
}
function addTwo(object) {
    return object.x + 2;
}
const box = { x: 0 };
for (const f of [nextValue, addTwo]) {
    jit.prepare(f);
    for (let i = 0; i < 16; ++i) {
        box.x = i;
        f(box);
    }
    jit.compile(f);
}
box.x = 2.25;
if (nextValue(box) !== 3.25) throw new Error("wrong value on tag failure");
box.x = 2147483646;
if (addTwo(box) !== 2147483648) throw new Error("ambiguous overflow");

// CHECK-FUNCTION: nextValue
// CHECK-PASS: exit unboxing
// CHECK: [[FIELD:v[0-9]+]] = LoadNamed
// CHECK: CheckInt32 ([[FIELD]]) [[[TAG:fs[0-9]+]]]
// CHECK: Int32Add ({{v[0-9]+}}, #i32:1) [[[ADD:fs[0-9]+]]]
// CHECK: [[TAG]]: pc {{[0-9]+}} at {r5=[[FIELD]]}
// CHECK: [[ADD]]: pc {{[0-9]+}} at {r5=#2147483647}

// CHECK-FUNCTION: addTwo
// CHECK-PASS: exit unboxing
// CHECK: [[ORIGINAL:v[0-9]+]] = LoadNamed
// CHECK: Int32Add ({{v[0-9]+}}, #i32:2) [[[TWO:fs[0-9]+]]]
// CHECK: [[TWO]]: pc {{[0-9]+}} at {r5=[[ORIGINAL]]}
