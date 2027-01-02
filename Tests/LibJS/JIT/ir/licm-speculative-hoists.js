// Checks in blocks that not every iteration runs move out of the loop too, speculatively. One that fails there exits
// with its own reason, Hoisted, so the code compiled next keeps such checks in the loop, and still moves those that
// every iteration runs.

function sum(object, other, n) {
    let total = 0;
    for (let i = 0; i < n; ++i) {
        total = (total + object.x) | 0;
        if (i === 7) total = (total + other.y) | 0;
    }
    return total;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum({ x: i }, { y: 1 }, 10);
jit.compile(sum);
sum({ x: 1 }, { z: 0, y: 2 }, 3);
jit.discard(sum);
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: loop invariant code motion
// CHECK: CheckShape
// CHECK-NEXT: CellAddress
// CHECK-NEXT: LoadNamed +0
// CHECK-NOT: CheckShape
// CHECK: loop:
// CHECK: CheckShape

console.log(sum({ x: 2 }, { y: 3 }, 10));

// A failed speculative hoist keeps the conditional shape check in the
// loop. The validity check still moves, so that the elements check
// which every iteration needs can move too.
let replace = false;
function beforeLoop() {
    // Stay out of line, so the loop needs to check the code is still valid.
    debugger;
    if (replace) globalThis.Math = { sqrt: x => x + 1 };
}
function afterExit(values, other, n) {
    beforeLoop();
    let total = 0;
    for (let i = 0; i < n; ++i) {
        if (i === 2) total += Math.sqrt(other.x);
        total += values[i];
    }
    return total;
}
const items = [1, 2, 3, 4];
jit.prepare(afterExit);
for (let i = 0; i < 16; ++i) afterExit(items, { x: 4 }, 4);
jit.compile(afterExit);
if (afterExit(items, { y: 1, x: 9 }, 2) !== 3) throw new Error("Wrong sum after exit");
if (!jit.exitSites(afterExit)[0].startsWith("Hoisted@")) throw new Error("Expected a speculative exit");
jit.discard(afterExit);
jit.compile(afterExit);

// CHECK-FUNCTION: afterExit
// CHECK-PASS: loop invariant code motion
// CHECK: AssumeValid
// CHECK: CheckElements Packed
// CHECK: loop:
// CHECK: CheckShape
// CHECK-NOT: CheckElements

if (afterExit(items, { x: 4 }, 4) !== 12) throw new Error("Wrong sum after recompilation");

// Invalidate the code before the hoisted check.
const original = Math;
replace = true;
const changed = afterExit(items, { x: 4 }, 4);
globalThis.Math = original;
if (changed !== 15) throw new Error("Read stale Math.sqrt");
