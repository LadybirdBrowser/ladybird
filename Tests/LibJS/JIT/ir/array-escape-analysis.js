// An array literal is never allocated if code only reads its length and its elements at constant indices.

function sum(a, b) {
    const pair = [a, b];
    return pair[0] + pair[1] + pair.length;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum(i, 1);
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: graph building
// CHECK: AllocateArray
// CHECK-PASS: escape analysis
// CHECK-NOT: AllocateArray
// CHECK-NOT: LoadElement
// CHECK-NOT: CheckBounds
// CHECK: Return

// Nor is one that an inlined callee does not read. Frame states describe it where the callee may exit.

function pick(names, value) {
    if (value > 100) return names.join();
    return value + 1;
}
function callsPick(value) {
    return pick([value, "x"], value);
}
jit.prepare(callsPick);
for (let i = 0; i < 10; ++i) callsPick(i);
jit.compile(callsPick);

// CHECK-FUNCTION: callsPick
// CHECK-PASS: graph building
// CHECK: AllocateArray
// CHECK-PASS: escape analysis
// CHECK-NOT: AllocateArray
// CHECK: Exit NoFeedback

// Reads at other indices, and writes, need the array.

function indexed(a, i) {
    const pair = [a, a];
    return pair[i];
}
jit.prepare(indexed);
for (let i = 0; i < 10; ++i) indexed(i, i % 2);
jit.compile(indexed);

// CHECK-FUNCTION: indexed
// CHECK-PASS: escape analysis
// CHECK: AllocateArray

if (callsPick(101) !== "101,x") throw new Error("wrong array");
if (sum(2, 3) !== 7) throw new Error("wrong sum");
