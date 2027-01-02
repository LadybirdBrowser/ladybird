// After resuming an async function, compiled code can sometimes go straight to the next continuation. It merges
// the completion type and value with the ones a normal resumption loads from the frame. Only the path that
// suspends needs to save the live slots to the frame.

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
// CHECK: LoadSlot r5
// CHECK-NEXT: LoadSlot r6
// CHECK-NEXT: LoadSlot r7
// CHECK-NEXT: LoadSlot l0
// CHECK-NEXT: Jump [[CONTINUATION:b[0-9]+]]
// CHECK: InitializeFrame
// CHECK-NOT: Suspend
// CHECK: [[AWAITED:v[0-9]+]] = TryAwait ([[ARGUMENT:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[AWAITED]], #empty) -> [[SUSPEND:b[0-9]+]], [[IMMEDIATE:b[0-9]+]]
// CHECK-NEXT: [[SUSPEND]] <- {{b[0-9]+}}:
// CHECK: StoreSlot l0
// CHECK-NEXT: [[VALUE:v[0-9]+]] = EmptyToUndefined ([[ARGUMENT]])
// CHECK-NEXT: Suspend pc [[NEXT:[0-9]+]] await
// CHECK-NEXT: Return ([[VALUE]])
// CHECK-NEXT: [[IMMEDIATE]] <- {{b[0-9]+}}:
// CHECK-NEXT: Jump [[CONTINUATION]]
// CHECK-NEXT: [[CONTINUATION]] (pc [[NEXT]]) <- [[RESUME]], [[IMMEDIATE]]:
// CHECK-NEXT: [[MERGEDTYPE:v[0-9]+]] = Phi ([[TYPE]], #1)
// CHECK-NEXT: [[MERGEDVALUE:v[0-9]+]] = Phi ([[RECEIVED]], [[AWAITED]])
// CHECK: CheckInt32 ([[MERGEDTYPE]])
// CHECK-NEXT: Int32StrictlyEquals
// CHECK-NEXT: BranchBool
// CHECK: CallSlowPath Throw @{{[0-9]+}} ([[MERGEDVALUE]])
// CHECK: CheckInt32 ([[MERGEDVALUE]])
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
