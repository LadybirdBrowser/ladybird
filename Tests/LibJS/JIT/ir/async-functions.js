// An async function runs from its start into its body, which has no initial suspension. It suspends at an await in
// compiled code like the interpreter's Await: it writes the slots live at the continuation to its frame, records the
// continuation and that the value is awaited, and returns the value. It resumes at an entry block of the continuation,
// which loads the completion type from r0, the value from r3 and the other live slots from the frame.

async function sum(values) {
    let total = 0;
    for (const value of values) total += await value;
    return total;
}
jit.prepare(sum);
const warm_up = [];
for (let i = 0; i < 10; ++i) warm_up.push(sum([1, 2, 3]));

// CHECK-FUNCTION: sum
// CHECK-PASS: graph building
// CHECK: Jump {{b[0-9]+}}
// CHECK-NEXT: [[RESUME:b[0-9]+]]:
// CHECK-NEXT: [[TYPE:v[0-9]+]] = LoadSlot r0
// CHECK: [[RECEIVED:v[0-9]+]] = LoadSlot r3
// CHECK: LoadSlot r6
// CHECK-NEXT: LoadSlot r7
// CHECK-NEXT: LoadSlot r8
// CHECK-NEXT: LoadSlot l0
// CHECK-NEXT: Jump [[CONTINUATION:b[0-9]+]]
// CHECK: InitializeFrame
// CHECK-NOT: Suspend
// CHECK: [[VALUE:v[0-9]+]] = EmptyToUndefined
// CHECK-NEXT: Suspend pc [[NEXT:[0-9]+]] await
// CHECK-NEXT: Return ([[VALUE]])
// CHECK: [[CONTINUATION]] (pc [[NEXT]]) <- [[RESUME]]:
// CHECK-NEXT: CheckInt32 ([[TYPE]])
// CHECK-NEXT: Int32StrictlyEquals
// CHECK-NEXT: BranchBool
// CHECK: CallSlowPath Throw @{{[0-9]+}} ([[RECEIVED]])
// CHECK: CheckInt32 ([[RECEIVED]])
// CHECK-NOT: Exit NoFeedback
// CHECK-NOT: Suspend
// CHECK: Return
// CHECK-NOT: osr entry
// CHECK: osr entry at pc [[NEXT]]: [[RESUME]]
// CHECK-NOT: osr entry

Promise.all(warm_up).then(() => {
    jit.compile(sum);
    sum([4, 5, 6]).then(total => console.log(total));
});
