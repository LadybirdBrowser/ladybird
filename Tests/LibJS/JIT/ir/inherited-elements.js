// OPTIONS: inline-depth=0

// An unrelated prototype change must not discard code for a hole. A change
// that supplies an indexed property must be visible to the next lookup.
function read(array, index) {
    return array[index];
}

function has(array, index) {
    return index in array;
}

const a = [1, , 3];
jit.prepare(has);
for (let i = 0; i < 10; ++i) has(a, i % 3);
if (!jit.compile(has)) throw new Error("has was not compiled");
if (has(a, 1)) throw new Error("hole");
jit.prepare(read);
for (let i = 0; i < 10; ++i) read(a, i % 3);
jit.compile(read);
Array.prototype.unrelated = 1;
if (read(a, 1) !== undefined || !jit.isCompiled(read) || jit.exitCount(read)) throw new Error("unrelated change");
delete Array.prototype.unrelated;

// CHECK-FUNCTION: read
// CHECK-PASS: frame initialization
// CHECK: BranchNoInheritedElements

function sum(array, visit) {
    let total = 0;
    for (let i = 0; i < array.length; ++i) {
        visit(i);
        total += array[i] ?? 0;
    }
    return total;
}

let change = false;
function visit(index) {
    if (change && index === 1) Object.prototype[1] = 7;
}

jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum(a, visit);
if (!jit.compile(sum)) throw new Error("sum was not compiled");
change = true;
if (sum(a, visit) !== 11) throw new Error("missed inherited element");
if (!has(a, 1)) throw new Error("missed inherited property");
delete Object.prototype[1];
if (has(a, 1)) throw new Error("deleted inherited property");
Array.prototype[1] = 9;
if (read(a, 1) !== 9) throw new Error("missed element after unrelated change");
Array.prototype.length = 0;
