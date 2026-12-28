// Code that exits into a loop that did not run before it was compiled is replaced once: the interpreter collects
// feedback in the loop while the code is still installed, also for the instructions whose slow paths record it.

class Item {
    constructor(value) {
        this.value = value;
    }
}
function sum(values) {
    debugger; // Keeps the function from being inlined.
    let result = 0;
    for (let i = 0; i < values.length; ++i) {
        for (const value of values[i]) result += new Item(value).value;
    }
    return result;
}
const nothing = [];
const values = Array.from({ length: 50 }, () => [1, 2]);
jit.prepare(sum);
for (let i = 0; i < 20; ++i) sum(nothing);
jit.compile(sum);
for (let i = 0; i < 100; ++i) {
    if (sum(values) !== 3 * values.length) throw new Error("The loop computed a wrong result");
}
if (!jit.isCompiled(sum)) throw new Error("The function has no code");
if (jit.discardCount(sum) !== 1) throw new Error(`The code was discarded ${jit.discardCount(sum)} times`);

// CHECK-FUNCTION: sum
// CHECK-PASS: graph building
// CHECK: osr entry at pc
