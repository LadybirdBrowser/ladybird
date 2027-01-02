// Different objects of one shape can each have a different closure as their getter.
function record(value) {
    return {
        get value() {
            return value;
        },
    };
}

function readClosure(object) {
    return object.value;
}
const a = record(3);
const b = record(42);
jit.prepare(readClosure);
for (let i = 0; i < 10; ++i) readClosure(i % 2 ? a : b);
jit.compile(readClosure);
if (readClosure(a) !== 3 || readClosure(b) !== 42) throw new Error("wrong closure");
if (jit.exitCount(readClosure)) throw new Error("exited on another closure");
const other = {
    get value() {
        return 81;
    },
};
if (readClosure(other) !== 81) throw new Error("missed a different getter body");

// CHECK-FUNCTION: readClosure
// CHECK-PASS: graph building
// CHECK: LoadAccessorFunction
// CHECK: CheckClosure

// Keep checking for a particular getter at sites that only saw one.
function readFixed(object) {
    return object.value;
}
jit.prepare(readFixed);
for (let i = 0; i < 10; ++i) readFixed(a);
jit.compile(readFixed);
if (readFixed(a) !== 3) throw new Error("wrong getter");
if (readFixed(b) !== 42) throw new Error("missed getter change");

// CHECK-FUNCTION: readFixed
// CHECK-PASS: graph building
// CHECK: CheckAccessorFunction
