// Calls of Math functions of one number and of charCodeAt and charAt are
// built as IR: the common case computes the result in IR, and branches on the
// callee and the operands go to a cold block. Math functions exit there,
// unless that happened at the site before, and sites that only saw the builtin
// check the callee against it.

function floorPlusAbs(x) {
    return Math.floor(x) + Math.abs(x);
}
jit.prepare(floorPlusAbs);
for (let i = 0; i < 10; ++i) floorPlusAbs(i + 0.5);
jit.compile(floorPlusAbs);

// CHECK-FUNCTION: floorPlusAbs
// CHECK-PASS: graph building
// CHECK: [[X:v[0-9]+]] = LoadSlot a0
// CHECK: CheckValue {{0x[0-9a-f]+}} ({{v[0-9]+}})
// CHECK-NEXT: BranchInt32Value ([[X]]) -> [[INT32:b[0-9]+]], [[OTHER:b[0-9]+]]
// CHECK: [[INT32]] <- {{b[0-9]+}}:
// CHECK-NEXT: [[INTEGER:v[0-9]+]] = RefineInt32Value ([[X]])
// CHECK-NEXT: UnboxInt32 ([[INTEGER]])
// CHECK: [[OTHER]] <- {{b[0-9]+}}:
// CHECK-NEXT: BranchDouble ([[X]]) -> [[DOUBLE:b[0-9]+]], [[COLD:b[0-9]+]]
// CHECK: [[DOUBLE]] <- {{b[0-9]+}}:
// CHECK-NEXT: [[REFINED:v[0-9]+]] = RefineDouble ([[X]])
// CHECK-NEXT: [[NUMBER:v[0-9]+]]:float64 = UnboxDouble ([[REFINED]])
// CHECK-NEXT: [[FLOORED:v[0-9]+]]:float64 = Float64Floor ([[NUMBER]])
// CHECK-NEXT: BoxFloat64 ([[FLOORED]])
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: Exit SlowPath
// CHECK: Float64Abs
// CHECK-NOT: CallSlowPath

// A site that exited calls the slow path instead.

function floorOf(x) {
    return Math.floor(x);
}
jit.prepare(floorOf);
for (let i = 0; i < 10; ++i) floorOf(i + 0.5);
jit.compile(floorOf);
floorOf("1.5");
jit.discard(floorOf);
jit.compile(floorOf);

// CHECK-FUNCTION: floorOf
// CHECK-PASS: graph building
// CHECK: BranchDouble ({{v[0-9]+}}) -> {{b[0-9]+}}, [[COLD:b[0-9]+]]
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: CallSlowPath Call @
// CHECK-NOT: Exit SlowPath

function characters(s, i) {
    return s.charCodeAt(i) + s.charAt(i).length;
}
jit.prepare(characters);
for (let i = 0; i < 10; ++i) characters("hello", i % 5);
jit.compile(characters);

// CHECK-FUNCTION: characters
// CHECK-PASS: graph building
// CHECK-NOT: BranchBuiltin
// CHECK: AssumeValid
// CHECK: BranchInt32Value ([[I:v[0-9]+]])
// CHECK: [[INTEGER:v[0-9]+]] = RefineInt32Value ([[I]])
// CHECK-NEXT: [[POSITION:v[0-9]+]]:int32 = UnboxInt32 ([[INTEGER]])
// CHECK: BranchNullish ([[I]])
// CHECK: [[INDEX:v[0-9]+]]:int32 = Phi ([[POSITION]], #i32:0)
// CHECK-NEXT: BranchString ([[S:v[0-9]+]])
// CHECK: [[STRING:v[0-9]+]] = RefineString ([[S]])
// CHECK-NEXT: [[ADDRESS:v[0-9]+]]:pointer = StringAddress ([[STRING]])
// CHECK-NEXT: [[LENGTH:v[0-9]+]]:int32 = StringLength ([[ADDRESS]])
// CHECK-NEXT: BranchIndexInBounds ([[INDEX]], [[LENGTH]])
// CHECK: [[IN_BOUNDS:v[0-9]+]]:int32 = RefineIndexInBounds ([[INDEX]], [[LENGTH]])
// CHECK-NEXT: [[LOADED:v[0-9]+]]:int32 = LoadStringCodeUnit ([[ADDRESS]], [[IN_BOUNDS]])
// CHECK-NEXT: BranchInt32GreaterThanEquals ([[LOADED]], #i32:0)
// CHECK: [[UNIT:v[0-9]+]]:int32 = RefineInt32GreaterThanEquals ([[LOADED]], #i32:0)
// CHECK: [[OTHER:v[0-9]+]]:int32 = CallIntrinsic StringCodeUnitAt
// CHECK: [[NUMBER:v[0-9]+]]:int32 = Phi ([[UNIT]], [[OTHER]])
// CHECK-NEXT: BoxInt32 ([[NUMBER]])
// CHECK: LoadStringCodeUnit
// CHECK: [[HOT:v[0-9]+]]:int32 = RefineInt32GreaterThanEquals
// CHECK: [[COLD:v[0-9]+]]:int32 = CallIntrinsic StringCodeUnitAt
// CHECK: [[CHARACTER:v[0-9]+]]:int32 = Phi ([[HOT]], [[COLD]])
// CHECK-NEXT: BranchInt32LessThan ([[CHARACTER]], #i32:256)
// CHECK: [[LATIN1:v[0-9]+]]:int32 = RefineInt32LessThan ([[CHARACTER]], #i32:256)
// CHECK-NEXT: SingleCharacterString ([[LATIN1]])

console.log(floorPlusAbs(-2.5), floorOf(-2.5), characters("abc", 1), characters("abc", 9));

// Int32 arguments take int32 paths: the absolute value of an int32 is the
// larger of it and its negation (which overflows, and exits, for the
// smallest), and its square root is that of its double.

function absAndSqrt(n) {
    const i = n | 0;
    return Math.abs(i) + Math.sqrt(i) + Math.ceil(i * 0.5) + Math.round(i * 0.25) + Math.trunc(i * 0.75);
}
jit.prepare(absAndSqrt);
for (let i = 0; i < 10; ++i) absAndSqrt(i - 5);
jit.compile(absAndSqrt);

// CHECK-FUNCTION: absAndSqrt
// CHECK-PASS: graph building
// CHECK: [[NEGATED:v[0-9]+]]:int32 = Int32Sub (#i32:0, [[I:v[0-9]+]])
// CHECK-NEXT: Int32Max ([[I]], [[NEGATED]])
// CHECK: [[DOUBLE:v[0-9]+]]:float64 = Int32ToFloat64 ([[I]])
// CHECK-NEXT: Float64Sqrt ([[DOUBLE]])
// CHECK: Float64Ceil
// CHECK: Float64Round
// CHECK: Float64Trunc

console.log(absAndSqrt(-9), absAndSqrt(16));

// The sign of an int32 is the int32 clamped to -1 and 1.

function signs(n, x) {
    return Math.sign(n | 0) + Math.sign(x * 0.5);
}
jit.prepare(signs);
for (let i = 0; i < 10; ++i) signs(i - 5, i - 4.5);
jit.compile(signs);

// CHECK-FUNCTION: signs
// CHECK-PASS: graph building
// CHECK: [[AT_MOST_ONE:v[0-9]+]]:int32 = Int32Min ({{v[0-9]+}}, #i32:1)
// CHECK-NEXT: Int32Max ([[AT_MOST_ONE]], #i32:-1)
// CHECK: Float64Sign

console.log(signs(-7, 0.5), signs(0, -0), signs(3, NaN));

// Math.clz32 counts the leading zero bits of ToInt32 of the number, whose bits
// are those of its ToUint32.

function leadingZeros(n, x) {
    return Math.clz32(n | 0) + Math.clz32(x * 0.5);
}
jit.prepare(leadingZeros);
for (let i = 0; i < 10; ++i) leadingZeros(i - 5, i + 0.5);
jit.compile(leadingZeros);

// CHECK-FUNCTION: leadingZeros
// CHECK-PASS: dead code elimination
// CHECK: [[N:v[0-9]+]]:int32 = CheckInt32
// CHECK: Int32CountLeadingZeros ([[N]])
// CHECK: [[PRODUCT:v[0-9]+]]:float64 = Float64Mul
// CHECK-NEXT: [[X:v[0-9]+]]:int32 = Float64ToInt32 ([[PRODUCT]])
// CHECK-NEXT: Int32CountLeadingZeros ([[X]])

console.log(leadingZeros(-1, 3e9), leadingZeros(0, -0.5));

// Math.fround rounds a double to a float and back, and an int32 as its double.

function floats(n, x) {
    return Math.fround(n | 0) + Math.fround(x * 0.1);
}
jit.prepare(floats);
for (let i = 0; i < 10; ++i) floats(i - 5, i + 0.5);
jit.compile(floats);

// CHECK-FUNCTION: floats
// CHECK-PASS: dead code elimination
// CHECK: [[N:v[0-9]+]]:float64 = Int32ToFloat64
// CHECK-NEXT: Float64Fround ([[N]])
// CHECK: [[PRODUCT:v[0-9]+]]:float64 = Float64Mul
// CHECK-NEXT: Float64Fround ([[PRODUCT]])

console.log(floats(16777217, 0.1), floats(-1, 1e300));

// Math.f16round rounds a double to a half and back, and an int32 as its double.

function halves(n, x) {
    return Math.f16round(n | 0) + Math.f16round(x * 0.1);
}
jit.prepare(halves);
for (let i = 0; i < 10; ++i) halves(i - 5, i + 0.5);
jit.compile(halves);

// CHECK-FUNCTION: halves
// CHECK-PASS: dead code elimination
// CHECK: [[N:v[0-9]+]]:float64 = Int32ToFloat64
// CHECK-NEXT: Float64F16round ([[N]])
// CHECK: [[PRODUCT:v[0-9]+]]:float64 = Float64Mul
// CHECK-NEXT: Float64F16round ([[PRODUCT]])

console.log(halves(2049, 0.1), halves(-1, 1e300));

// Math.exp, log, sin, cos, tan and pow of numbers call the runtime's functions
// of doubles, which only compute: the code after them keeps what it knew, and
// a call of loop invariant numbers moves out of the loop.

function bias(base, values) {
    let sum = 0;
    for (let i = 0; i < values.length; ++i) sum += Math.pow(values[i], Math.log(1 - base * 0.5) / Math.LN2);
    return sum;
}
jit.prepare(bias);
for (let i = 0; i < 10; ++i) bias(0.25, [0.5, 0.75]);
jit.compile(bias);

// CHECK-FUNCTION: bias
// CHECK-PASS: graph building
// CHECK: CallFloat64Log
// CHECK: CallFloat64Pow
// CHECK-NOT: CallSlowPath Call @
// CHECK-PASS: loop invariant code motion
// CHECK: CallFloat64Log
// CHECK: loop:
// CHECK-NOT: CallFloat64Log
// CHECK: CallFloat64Pow

function trigonometry(x) {
    return Math.sin(x) + Math.cos(x) + Math.tan(x) + Math.exp(x);
}
jit.prepare(trigonometry);
for (let i = 0; i < 10; ++i) trigonometry(i * 0.5);
jit.compile(trigonometry);

// CHECK-FUNCTION: trigonometry
// CHECK-PASS: dead code elimination
// CHECK: CallFloat64Sin
// CHECK: CallFloat64Cos
// CHECK: CallFloat64Tan
// CHECK: CallFloat64Exp
// CHECK-NOT: CallSlowPath

console.log(bias(0.25, [0.5, 0.75]), trigonometry(0.5), trigonometry(2));

// So do the other functions of Math that compute with numbers.

function others(x, y) {
    return (
        Math.acos(x) +
        Math.asin(x) +
        Math.atan(x) +
        Math.acosh(x) +
        Math.asinh(x) +
        Math.atanh(x) +
        Math.cosh(x) +
        Math.sinh(x) +
        Math.tanh(x) +
        Math.cbrt(x) +
        Math.expm1(x) +
        Math.log1p(x) +
        Math.log10(x) +
        Math.log2(x) +
        Math.atan2(x, y)
    );
}
jit.prepare(others);
for (let i = 0; i < 10; ++i) others(i * 0.05, i + 1.5);
jit.compile(others);

// CHECK-FUNCTION: others
// CHECK-PASS: dead code elimination
// CHECK: CallFloat64Acos
// CHECK: CallFloat64Asin
// CHECK: CallFloat64Atan
// CHECK: CallFloat64Acosh
// CHECK: CallFloat64Asinh
// CHECK: CallFloat64Atanh
// CHECK: CallFloat64Cosh
// CHECK: CallFloat64Sinh
// CHECK: CallFloat64Tanh
// CHECK: CallFloat64Cbrt
// CHECK: CallFloat64Expm1
// CHECK: CallFloat64Log1p
// CHECK: CallFloat64Log10
// CHECK: CallFloat64Log2
// CHECK: CallFloat64Atan2
// CHECK-NOT: CallSlowPath

console.log(others(0.5, 2));

// Math.hypot of two, three and four numbers calls the runtime's function of
// that many doubles; a call of loop invariant numbers moves out of the loop.

function lengths(x, y, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += Math.hypot(x, y) + Math.hypot(x, y, i) + Math.hypot(x, y, x, i);
    return sum;
}
jit.prepare(lengths);
for (let i = 0; i < 10; ++i) lengths(i * 0.5, 3, 2);
jit.compile(lengths);

// CHECK-FUNCTION: lengths
// CHECK-PASS: loop invariant code motion
// CHECK: CallFloat64Hypot2
// CHECK: Jump
// CHECK: CallFloat64Hypot3
// CHECK: CallFloat64Hypot4
// CHECK-NOT: CallSlowPath

console.log(lengths(3, 4, 3));

// Calls that name the builtins otherwise are built from the callee that their
// feedback saw.

const math = Math;
const fromCharCode = String.fromCharCode;
function otherNames(x, s) {
    return math.floor(x) + math.pow(x, 3) + s["charCodeAt"](1) + fromCharCode(65);
}
jit.prepare(otherNames);
for (let i = 0; i < 10; ++i) otherNames(i + 0.5, "hello");
jit.compile(otherNames);

// CHECK-FUNCTION: otherNames
// CHECK-PASS: graph building
// CHECK: Float64Floor
// CHECK: CallFloat64Pow
// CHECK: LoadStringCodeUnit
// CHECK: SingleCharacterString

console.log(otherNames(2.5, "abc"));

// A square is a multiplication, whichever way it is written.

function squares(x) {
    return x ** 2 - Math.pow(x, 2);
}
jit.prepare(squares);
for (let i = 0; i < 10; ++i) squares(i + 0.5);
jit.compile(squares);

// CHECK-FUNCTION: squares
// CHECK-PASS: graph building
// CHECK-NOT: CallFloat64Pow
// CHECK-NOT: CallSlowPath Exp
// CHECK: Float64Mul
// CHECK-NOT: CallFloat64Pow

console.log(squares(2.5));

// Math.random draws a number from the generator of the function's realm in
// the code, which only changes the state of the generator: the code after it
// keeps what it knew. Every draw gives its own number, so two calls stay two
// draws, and a draw in a loop stays there.

function randomBytes(bytes) {
    for (let i = 0; i < bytes.length; ++i) bytes[i] = Math.floor(100 * Math.random() + 20);
    return Math.random() - Math.random();
}
jit.prepare(randomBytes);
for (let i = 0; i < 10; ++i) randomBytes(new Uint8Array(8));
jit.compile(randomBytes);

// CHECK-FUNCTION: randomBytes
// CHECK-PASS: graph building
// CHECK: CallFloat64Random
// CHECK-NOT: CallNative
// CHECK-NOT: CallSlowPath Call @
// CHECK-PASS: loop invariant code motion
// CHECK-NOT: CallFloat64Random
// CHECK: loop:
// CHECK: [[FIRST:v[0-9]+]]:float64 = CallFloat64Random
// CHECK: [[SECOND:v[0-9]+]]:float64 = CallFloat64Random
// CHECK: Float64Sub ([[FIRST]], [[SECOND]])
// CHECK: CallFloat64Random

{
    const bytes = new Uint8Array(64);
    const difference = randomBytes(bytes);
    console.log(
        bytes.every(byte => byte >= 20 && byte < 120),
        new Set(bytes).size > 8,
        difference > -1 && difference < 1 && difference !== 0
    );
}
