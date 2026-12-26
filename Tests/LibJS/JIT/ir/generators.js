// A generator suspends in compiled code like the interpreter's Yield: it writes the slots live at the continuation to
// its frame, records the continuation, and returns the value. It resumes at an entry block of the continuation, which
// loads those slots from the frame like an on-stack replacement entry, including the completion type in r0.

function* counter(limit) {
    for (let i = 0; i < limit; ++i) yield i;
}
jit.prepare(counter);
for (let i = 0; i < 10; ++i) [...counter(5)];
jit.compile(counter);

// CHECK-FUNCTION: counter
// CHECK-PASS: graph building
// CHECK: Jump {{b[0-9]+}}
// CHECK: Jump {{b[0-9]+}}
// CHECK-NEXT: [[RESUME:b[0-9]+]]:
// CHECK-NEXT: [[TYPE:v[0-9]+]] = LoadSlot r0
// CHECK: LoadSlot l0
// CHECK-NEXT: LoadSlot a0
// CHECK-NEXT: Jump [[CONTINUATION:b[0-9]+]]
// CHECK: InitializeFrame
// CHECK-NEXT: Suspend pc [[START:[0-9]+]]
// CHECK-NEXT: Return (#undefined)
// CHECK-NOT: Suspend
// CHECK: Return (#undefined)
// CHECK: StoreSlot l0 ([[COUNTER:v[0-9]+]])
// CHECK-NEXT: [[VALUE:v[0-9]+]] = EmptyToUndefined ([[COUNTER]])
// CHECK-NEXT: Suspend pc [[NEXT:[0-9]+]]
// CHECK-NEXT: Return ([[VALUE]])
// CHECK: [[CONTINUATION]] (pc [[NEXT]]) <- [[RESUME]]:
// CHECK-NEXT: CheckInt32 ([[TYPE]])
// CHECK-NEXT: Int32StrictlyEquals
// CHECK-NEXT: BranchBool
// CHECK: osr entry at pc [[START]]: {{b[0-9]+}}
// CHECK-NEXT: osr entry at pc [[NEXT]]: [[RESUME]]
// CHECK-PASS: dead code elimination
// CHECK-NOT: EmptyToUndefined

console.log([...counter(3)].join());
