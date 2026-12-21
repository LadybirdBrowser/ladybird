// Object.hasOwn and hasOwnProperty with array index keys probe the elements like `in` does, and answer for indices
// the storage does not hold and for objects whose indexed properties are no packed or holey storage, so the code
// never exits to the builtin for them.

const objects = [[1, 2, 3, 4, 5], [1, , 3], { 0: 1, 1: 2, 5: 3 }];
function countOwn(n) {
    let count = 0;
    for (let i = 0; i < n; ++i) if (Object.hasOwn(objects[i % 3], i & 7)) ++count;
    return count;
}
jit.prepare(countOwn);
countOwn(30);
jit.compile(countOwn);
if (countOwn(48) !== 20) throw new Error("wrong count");
if (jit.exitCount(countOwn) !== 0) throw new Error("the probe exited");

// CHECK-FUNCTION: countOwn
// CHECK-PASS: frame initialization
// CHECK: ProbeHasOwnProperty
// CHECK-COUNT-0: CallSlowPath
// CHECK-COUNT-0: CallNative

function countOwnProperty(n) {
    let count = 0;
    for (let i = 0; i < n; ++i) if (objects[i % 3].hasOwnProperty(i & 7)) ++count;
    return count;
}
jit.prepare(countOwnProperty);
countOwnProperty(30);
jit.compile(countOwnProperty);
if (countOwnProperty(48) !== 20) throw new Error("wrong count");
if (jit.exitCount(countOwnProperty) !== 0) throw new Error("the probe exited");

// CHECK-FUNCTION: countOwnProperty
// CHECK-PASS: frame initialization
// CHECK: ProbeHasOwnProperty
// CHECK-COUNT-0: CallSlowPath
// CHECK-COUNT-0: CallNative
