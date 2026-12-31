// Calls of String builtins with inline paths for common arguments, and a cold slow path for the rest.

// String.fromCodePoint of a Latin-1 code point is the VM's string of that character. Others, and the negative ones it
// throws for, compare above it as unsigned numbers, and take the slow path.

function fromCodePoint(code) {
    return String.fromCodePoint(code);
}
jit.prepare(fromCodePoint);
for (let i = 0; i < 10; ++i) fromCodePoint(65 + i);
jit.compile(fromCodePoint);

// CHECK-FUNCTION: fromCodePoint
// CHECK-PASS: graph building
// CHECK: [[CODE:v[0-9]+]]:int32 = UnboxInt32
// CHECK-NEXT: BranchInt32Below ([[CODE]], #i32:256)
// CHECK: SingleCharacterString
// CHECK: CallSlowPath Call @

console.log(fromCodePoint(66), fromCodePoint(0x1f600));

// String.prototype.substr of int32 positions and lengths calls the runtime's helper without a native frame. An absent
// length clamps to the rest of the string, like the undefined length the builtin reads.

function substrings(s, start, length) {
    return s.substr(start, length) + s.substr(start);
}
jit.prepare(substrings);
for (let i = 0; i < 10; ++i) substrings("hello world", i - 3, i);
jit.compile(substrings);

// CHECK-FUNCTION: substrings
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeSubstr ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic StringPrototypeSubstr ({{v[0-9]+}}, {{v[0-9]+}}, #i32:2147483647)

console.log(substrings("hello world", -5, 3));

// String.prototype.at of an int32 index reads the code unit like charAt, at the index plus the length where the index
// is negative, which the bounds check then checks.

function last(s, i) {
    return s.at(-1) + s.at(i);
}
jit.prepare(last);
for (let i = 0; i < 10; ++i) last("hello", i - 5);
jit.compile(last);

// CHECK-FUNCTION: last
// CHECK-PASS: graph building
// CHECK: [[LENGTH:v[0-9]+]]:int32 = StringLength
// CHECK-NEXT: [[SIGN:v[0-9]+]]:int32 = Int32RightShift ([[I:v[0-9]+]], #i32:31)
// CHECK-NEXT: [[OFFSET:v[0-9]+]]:int32 = Int32BitwiseAnd ([[SIGN]], [[LENGTH]])
// CHECK-NEXT: [[INDEX:v[0-9]+]]:int32 = Int32WrappingAdd ([[I]], [[OFFSET]])
// CHECK-NEXT: BranchIndexInBounds ([[INDEX]], [[LENGTH]])
// CHECK: LoadStringCodeUnit
// CHECK: SingleCharacterString
// CHECK: Int32RightShift

console.log(last("hello", -2), last("\u00e9", 0));

// new String(string) makes the String object through the runtime's helper.

function box(s) {
    return new String(s);
}
jit.prepare(box);
for (let i = 0; i < 10; ++i) box("x" + i);
jit.compile(box);

// CHECK-FUNCTION: box
// CHECK-PASS: graph building
// CHECK: [[STRING:v[0-9]+]] = RefineString
// CHECK-NEXT: CallIntrinsic NewStringObject ({{.*}}, [[STRING]])
// CHECK: CallSlowPath CallConstruct

console.log(box("abc").length);

// A first indexed read can encounter deferred storage. Keep the integer
// result on that path too, with the bounds check before both reads.
function readCodeUnit(string, index) {
    return string.charCodeAt(index);
}
jit.prepare(readCodeUnit);
for (let i = 0; i < 10; ++i) readCodeUnit("abc", i % 3);
jit.compile(readCodeUnit);

// CHECK-FUNCTION: readCodeUnit
// CHECK-PASS: graph building
// CHECK: StringLength
// CHECK-NOT: BranchInt32GreaterThanEquals
// CHECK: BranchIndexInBounds
// CHECK: LoadStringCodeUnit
// CHECK-NEXT: BranchInt32GreaterThanEquals
// CHECK: CallIntrinsic StringCodeUnitAt

console.log(readCodeUnit("abc".repeat(1024), 3001), readCodeUnit("x", -1));

// The first code unit is also the default when no argument is passed.
function firstCodeUnit(string) {
    return string.charCodeAt();
}
jit.prepare(firstCodeUnit);
for (let i = 0; i < 10; ++i) firstCodeUnit("abc");
jit.compile(firstCodeUnit);

// CHECK-FUNCTION: firstCodeUnit
// CHECK-PASS: graph building
// CHECK: BranchIndexInBounds (#i32:0,
// CHECK: LoadStringCodeUnit

console.log(
    firstCodeUnit("hello"),
    firstCodeUnit(""),
    firstCodeUnit({
        charCodeAt(...args) {
            return args.length;
        },
    })
);

// A missing or non-trailing second unit returns the lead surrogate itself.
function point(string, index) {
    return string.codePointAt(index);
}
jit.prepare(point);
for (let i = 0; i < 10; ++i) point("abc", i % 3);
jit.compile(point);

// CHECK-FUNCTION: point
// CHECK-PASS: graph building
// CHECK: BranchInt32Value
// CHECK: BranchNullish
// CHECK: BranchIndexInBounds
// CHECK: LoadStringCodePoint
// CHECK-NEXT: BranchInt32GreaterThanEquals
// CHECK: CallIntrinsic StringCodePointAt
// CHECK-COUNT-0: LoadStringCodeUnit
// CHECK-COUNT-0: CallSlowPath

console.log(point("\ud83d", 0), point("\ud83d!", 0), point("😀", 0), point("😀", 1), point("😀", 2));

function stringLength(string) {
    return string.length;
}
jit.prepare(stringLength);
for (let i = 0; i < 10; ++i) stringLength("ab" + i);
jit.compile(stringLength);
if (stringLength("a😃") !== 3) throw new Error("wrong string length");

// CHECK-FUNCTION: stringLength
// CHECK-PASS: graph building
// CHECK: BranchString
// CHECK: StringLength
// CHECK-COUNT-0: BranchMagicalLength
// CHECK-COUNT-0: ProbePropertyCache
// CHECK-COUNT-0: CallSlowPath GetLength

if (stringLength([1, 2]) !== 2) throw new Error("wrong array length after string");
