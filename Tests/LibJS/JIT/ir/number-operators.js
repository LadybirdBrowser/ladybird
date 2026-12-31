// Arithmetic whose feedback only saw numbers checks its operands to be numbers once and operates on doubles, exiting
// for other operands. Constant operands need no check.

function numbers(a, b) {
    return a * b + 0.5;
}
jit.prepare(numbers);
for (let i = 0; i < 10; ++i) {
    numbers(i, 2.5);
    numbers(i, 3);
}
jit.compile(numbers);

// CHECK-FUNCTION: numbers
// CHECK-PASS: dead code elimination
// CHECK: [[A:v[0-9]+]]:float64 = CheckNumber
// CHECK-NEXT: [[B:v[0-9]+]]:float64 = CheckNumber
// CHECK-NEXT: [[PRODUCT:v[0-9]+]]:float64 = Float64Mul ([[A]], [[B]])
// CHECK-NOT: CheckNumber
// CHECK: [[SUM:v[0-9]+]]:float64 = Float64Add ([[PRODUCT]], #0x3fe0000000000000)
// CHECK-NEXT: BoxFloat64 ([[SUM]])
// CHECK-NOT: Branch

// Bitwise operations on numbers convert them with ToInt32.

function numberBits(a, b) {
    return ((a | b) ^ ~a) >>> 0;
}
jit.prepare(numberBits);
for (let i = 0; i < 10; ++i) {
    numberBits(i * 1e9, 0.5);
    numberBits(-i, 3);
}
jit.compile(numberBits);

// CHECK-FUNCTION: numberBits
// CHECK-PASS: dead code elimination
// CHECK: [[A:v[0-9]+]]:float64 = CheckNumber
// CHECK: Float64ToInt32 ([[A]])
// CHECK: Int32BitwiseOr
// CHECK: Int32BitwiseXor ({{v[0-9]+}}, #i32:-1)
// CHECK-NOT: RightShift
// CHECK: [[UNSIGNED:v[0-9]+]]:float64 = Uint32ToFloat64
// CHECK-NEXT: BoxFloat64 ([[UNSIGNED]])
// CHECK-NOT: Branch

// Arithmetic that exited for another operand takes one path per kind of operand once recompiled: int32 values (with
// int32 operations that exit where results do not fit), then numbers as doubles. Other operands go to one slow path.
// The next operation, whose feedback only saw numbers, checks the joined result to be a number once.

// Compiles `f`, makes it exit with `args`, and compiles it again.
function recompileAfterExit(f, ...args) {
    jit.compile(f);
    f(...args);
    jit.discard(f);
    jit.compile(f);
}

const notANumber = { valueOf: () => 2 };

function mixed(a, b) {
    return a * b + 0.5;
}
jit.prepare(mixed);
for (let i = 0; i < 10; ++i) {
    mixed(i, 2.5);
    mixed(i, 3);
}
recompileAfterExit(mixed, notANumber, 3);

// CHECK-FUNCTION: mixed
// CHECK-PASS: dead code elimination
// CHECK: BranchInt32Value ([[A:v[0-9]+]])
// CHECK: Int32Mul
// CHECK: BranchDouble ([[A]])
// CHECK: Float64Mul
// CHECK: cold:
// CHECK-NEXT: CallSlowPath Mul
// CHECK: [[PRODUCT:v[0-9]+]] = Phi ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK-NEXT: [[NUMBER:v[0-9]+]]:float64 = CheckNumber ([[PRODUCT]])
// CHECK-NEXT: [[SUM:v[0-9]+]]:float64 = Float64Add ([[NUMBER]], #0x3fe0000000000000)
// CHECK-NEXT: BoxFloat64 ([[SUM]])
// CHECK-NOT: CallSlowPath Add

// Bitwise operations convert doubles with ToInt32. An unsigned shift whose results did not fit an int32 makes a double.

function bits(a, b) {
    return ((a | b) ^ ~a) >>> 0;
}
jit.prepare(bits);
for (let i = 0; i < 10; ++i) {
    bits(i * 1e9, 0.5);
    bits(-i, 3);
}
recompileAfterExit(bits, notANumber, 3);

// CHECK-FUNCTION: bits
// CHECK-PASS: dead code elimination
// CHECK: [[DOUBLE:v[0-9]+]]:float64 = UnboxDouble
// CHECK-NEXT: Float64ToInt32 ([[DOUBLE]])
// CHECK: Int32BitwiseOr
// CHECK: Int32BitwiseXor ({{v[0-9]+}}, #i32:-1)
// CHECK-NOT: RightShift
// CHECK: [[UNSIGNED:v[0-9]+]]:float64 = Uint32ToFloat64
// CHECK-NEXT: BoxFloat64 ([[UNSIGNED]])

// Remainders of int32 values exit for -0; negating a -0 result negates a double.

function remainder(a, b) {
    return -(a % b);
}
jit.prepare(remainder);
for (let i = 1; i < 10; ++i) remainder(i * 7, i);
jit.compile(remainder);

// CHECK-FUNCTION: remainder
// CHECK-PASS: dead code elimination
// CHECK: [[REMAINDER:v[0-9]+]]:int32 = Int32Mod ({{v[0-9]+}}, {{v[0-9]+}}) [fs0]
// CHECK-NEXT: [[DOUBLE:v[0-9]+]]:float64 = Int32ToFloat64 ([[REMAINDER]])
// CHECK-NEXT: Float64Negate ([[DOUBLE]])

// Updates and comparisons of doubles, recompiled after an exit for another operand.

function count(x) {
    let n = x;
    n++;
    return n < 10.5;
}
jit.prepare(count);
for (let i = 0; i < 10; ++i) {
    count(i);
    count(i + 0.25);
}
recompileAfterExit(count, notANumber);

// CHECK-FUNCTION: count
// CHECK-PASS: dead code elimination
// CHECK: Int32Add ({{v[0-9]+}}, #i32:1)
// CHECK: CallSlowPath Increment
// CHECK: Float64Add ({{v[0-9]+}}, #0x3ff0000000000000)
// CHECK: [[COUNT:v[0-9]+]] = Phi ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK-NEXT: [[NUMBER:v[0-9]+]]:float64 = CheckNumber ([[COUNT]])
// CHECK-NOT: CallSlowPath LessThan
// CHECK: Float64LessThan ([[NUMBER]], #0x4025000000000000)

// An update whose old value stays in use gets both values out of its slow path.

function countAndKeep(x) {
    let n = x;
    const before = n++;
    return n + before;
}
jit.prepare(countAndKeep);
for (let i = 0; i < 10; ++i) {
    countAndKeep(i);
    countAndKeep(i + 0.25);
}
recompileAfterExit(countAndKeep, notANumber);

// CHECK-FUNCTION: countAndKeep
// CHECK-PASS: dead code elimination
// CHECK: Int32Add ({{v[0-9]+}}, #i32:1)
// CHECK: CallSlowPath PostfixIncrement
// CHECK-NEXT: SlowPathOutput 1

// Divisions of int32 values make numbers that are rarely int32 values, so a
// division whose feedback only saw int32 operands checks that they are numbers
// too, and exits for other operands.

function ratio(a, b) {
    return a / b;
}
jit.prepare(ratio);
for (let i = 1; i < 10; ++i) ratio(i * 6, 3);
jit.compile(ratio);

// CHECK-FUNCTION: ratio
// CHECK-PASS: dead code elimination
// CHECK: [[A:v[0-9]+]]:float64 = CheckNumber
// CHECK-NEXT: [[B:v[0-9]+]]:float64 = CheckNumber
// CHECK-NEXT: Float64Div ([[A]], [[B]])
// CHECK-NOT: CallSlowPath Div

function readAsInteger(array, index) {
    return array[index] | 0;
}

const values = [42, , -1, false, true, undefined, null, NaN, 3.75];
jit.prepare(readAsInteger);
for (let i = 0; i < 10; ++i) {
    readAsInteger(values, 0);
    readAsInteger(values, 1);
}
jit.compile(readAsInteger);
for (let i = 0; i < values.length; ++i) {
    if (readAsInteger(values, i) !== [42, 0, -1, 0, 1, 0, 0, 0, 3][i]) throw new Error("wrong ToInt32");
}
if (readAsInteger([{ valueOf: () => 13 }], 0) !== 13) throw new Error("missed valueOf");

// CHECK-FUNCTION: readAsInteger
// CHECK-PASS: graph building
// CHECK: BranchInt32Payload
// CHECK: UnboxInt32

function countMatches(count, array, value) {
    return count + array.includes(value);
}

jit.prepare(countMatches);
for (let i = 0; i < 10; ++i) countMatches(i, values, i);
jit.compile(countMatches);
if (countMatches(41, values, undefined) !== 42) throw new Error("missing match");
if (countMatches(41, values, 1) !== 41) throw new Error("spurious match");
if (countMatches(2147483647, values, NaN) !== 2147483648) throw new Error("overflow");

// CHECK-FUNCTION: countMatches
// CHECK-PASS: graph building
// CHECK: BranchInt32OrBoolean
// CHECK: Int32Add
