// parseInt of an int32 in radix 10 is the int32, of a double that ToString writes without an exponent its
// truncation, and of a string a call of the runtime helper that parses it, which makes no cell and writes nothing.
// Everything else exits.

function parse(x) {
    return parseInt(x);
}
jit.prepare(parse);
for (let i = 0; i < 10; ++i) parse(i % 2 ? i : String(i));
jit.compile(parse);
if (parse(7.5) !== 7 || parse("ff") === parse("ff") || parse(-0.5) !== -0) throw new Error("wrong parse");

// CHECK-FUNCTION: parse
// CHECK-PASS: graph building
// CHECK: [[X:v[0-9]+]] = LoadSlot a0
// CHECK: BranchInt32Value ([[X]]) -> [[INT32:b[0-9]+]], [[OTHER:b[0-9]+]]
// CHECK: [[INT32]] <- {{b[0-9]+}}:
// CHECK-NEXT: [[INTEGER:v[0-9]+]] = RefineInt32Value ([[X]])
// CHECK-NEXT: Jump [[JOIN:b[0-9]+]]
// CHECK: [[OTHER]] <- {{b[0-9]+}}:
// CHECK-NEXT: BranchDouble ([[X]]) -> [[DOUBLE:b[0-9]+]], [[NOT_NUMBER:b[0-9]+]]
// CHECK: [[DOUBLE]] <- {{b[0-9]+}}:
// CHECK: [[NUMBER:v[0-9]+]]:float64 = UnboxDouble
// CHECK-NEXT: [[MAGNITUDE:v[0-9]+]]:float64 = Float64Abs ([[NUMBER]])
// CHECK-NEXT: BranchFloat64GreaterThanEquals ([[MAGNITUDE]], #0x3eb0c6f7a0b5ed8d)
// CHECK: [[NOT_NUMBER]] <- {{b[0-9]+}}:
// CHECK-NEXT: BranchString ([[X]]) -> [[STRING:b[0-9]+]], [[COLD:b[0-9]+]]
// CHECK: BranchFloat64LessThan ([[MAGNITUDE]], #0x444b1ae4d6e2ef50)
// CHECK: Float64Trunc ([[NUMBER]])
// CHECK: [[STRING]] <- {{b[0-9]+}}:
// CHECK-NEXT: [[REFINED:v[0-9]+]] = RefineString ([[X]])
// CHECK-NEXT: CallIntrinsic ParseIntOfString ([[REFINED]], #i32:0)
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: Exit SlowPath
// CHECK-NOT: CallSlowPath
// CHECK: Return

// A radix other than 10 leaves only strings to parse inline.

function sumHex(string, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += Number.parseInt(string, 16);
    return sum;
}
jit.prepare(sumHex);
for (let i = 0; i < 10; ++i) sumHex("1f", 4);
jit.compile(sumHex);
if (sumHex("1f", 4) !== 124) throw new Error("wrong sum");

// CHECK-FUNCTION: sumHex
// CHECK-PASS: graph building
// CHECK-NOT: BranchDouble
// CHECK: CallIntrinsic ParseIntOfString ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK-NOT: CallSlowPath

// After an exit for a double that the inline path leaves to the builtin, the recompiled code calls the builtin there
// and keeps the inline paths.

function parseAfterExit(x) {
    return parseInt(x);
}
jit.prepare(parseAfterExit);
for (let i = 0; i < 10; ++i) parseAfterExit(i + 0.5);
jit.compile(parseAfterExit);
if (!Number.isNaN(parseAfterExit(NaN))) throw new Error("wrong parse of NaN");
jit.discard(parseAfterExit);
for (let i = 0; i < 10; ++i) parseAfterExit(i + 0.5);
jit.compile(parseAfterExit);
if (parseAfterExit(7.5) !== 7 || parseAfterExit(1e-7) !== 1) throw new Error("wrong parse after the exit");

// CHECK-FUNCTION: parseAfterExit
// CHECK-PASS: graph building
// CHECK: Float64Trunc
// CHECK: CallIntrinsic ParseIntOfString
// CHECK: CallSlowPath Call @
// CHECK-NOT: Exit SlowPath
// CHECK-NOT: CallNative
