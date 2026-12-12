// OPTIONS: warmup=2,threshold=1

// The second call finishes warming up at Enter. The third call takes a
// snapshot before running the body, so only the second can supply feedback.
function increment(value) {
    return value + 1;
}
increment(1);
increment(2);
increment(3);

// CHECK-FUNCTION: increment
// CHECK-PASS: frame initialization
// CHECK-NOT: Exit NoFeedback
// CHECK: Int32Add
