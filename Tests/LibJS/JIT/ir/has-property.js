// `hasOwnProperty` calls and `in` probe whether the object has the property
// where the VM can tell without running code. Otherwise, `in` takes its slow
// path in a cold block, and the call exits, until it did once.

function own(o, k) {
    return o.hasOwnProperty(k);
}
jit.prepare(own);
for (let i = 0; i < 10; ++i) own({ a: 1 }, i % 2 ? "a" : "b");
jit.compile(own);

// CHECK-FUNCTION: own
// CHECK-PASS: frame initialization
// CHECK: CheckShape
// CHECK: [[HAS:v[0-9]+]] = ProbeHasOwnProperty ([[O:v[0-9]+]], [[K:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[HAS]], #empty)
// CHECK: cold:
// CHECK-NEXT: Exit SlowPath

function has(o, k) {
    return k in o;
}
jit.prepare(has);
for (let i = 0; i < 10; ++i) has([1, 2], i % 3);
jit.compile(has);

// CHECK-FUNCTION: has
// CHECK-PASS: frame initialization
// CHECK: [[HAS:v[0-9]+]] = ProbeHasProperty ([[O:v[0-9]+]], [[K:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[HAS]], #empty)
// CHECK: cold:
// CHECK-NEXT: CallSlowPath In {{@[0-9]+}} ([[K]], [[O]])

function choose(o, k) {
    return o.hasOwnProperty(k) ? 42 : 17;
}
jit.prepare(choose);
for (let i = 0; i < 10; ++i) choose({ a: 1 }, i % 2 ? "a" : "b");
jit.compile(choose);

// CHECK-FUNCTION: choose
// CHECK-PASS: frame initialization
// CHECK: [[RESULT:v[0-9]+]] = ProbeHasOwnProperty
// CHECK-NEXT: BranchTaggedEquals ([[RESULT]], #empty)
// CHECK: BranchTaggedEquals ([[RESULT]], #true)

function readPresent(array, index) {
    if (index in array) return array[index];
    return 42;
}
jit.prepare(readPresent);
for (let i = 0; i < 10; ++i) readPresent([1, , 3], i % 3);
jit.compile(readPresent);

// CHECK-FUNCTION: readPresent
// CHECK-PASS: graph building
// CHECK: CheckElements Holey
// CHECK: LoadElementAt Holey
// CHECK: BranchNoInheritedElements

function enumerable(o, k) {
    return o.propertyIsEnumerable(k);
}
jit.prepare(enumerable);
for (let i = 0; i < 20; ++i) enumerable({ a: 1 }, i % 2 ? "a" : "b");
jit.compile(enumerable);
const hidden = { a: 1 };
Object.defineProperty(hidden, "a", { enumerable: false });
if (enumerable(hidden, "a") || !enumerable({ a: 2 }, "a")) throw new Error("attributes");

// CHECK-FUNCTION: enumerable
// CHECK-PASS: frame initialization
// CHECK: [[HAS:v[0-9]+]] = ProbePropertyIsEnumerable
// CHECK-NEXT: BranchTaggedEquals ([[HAS]], #empty)
// CHECK-COUNT-0: CallNative

function callEnumerable(o, k) {
    return Object.prototype.propertyIsEnumerable.call(o, k) ? 42 : 17;
}
jit.prepare(callEnumerable);
for (let i = 0; i < 15; ++i) callEnumerable([0, 1], i % 3);
jit.compile(callEnumerable);
if (callEnumerable([1, , 2], 1) !== 17 || callEnumerable([1, , 2], 2) !== 42) throw new Error("indices");

// CHECK-FUNCTION: callEnumerable
// CHECK-PASS: frame initialization
// CHECK: ProbePropertyIsEnumerable
// CHECK-COUNT-0: CallNative

// A present named property is determined by the shape, even if it is
// an accessor. A miss needs to rule out properties outside the shape.
function hasField(o) {
    return Object.hasOwn(o, "x");
}

function hasLength(o) {
    return o.hasOwnProperty("length");
}

function enumerableField(o) {
    return o.propertyIsEnumerable("x");
}

const withHiddenField = Object.defineProperty({}, "x", { get() {} });
for (const test of [hasField, hasLength, enumerableField]) {
    jit.prepare(test);
    for (let i = 0; i < 10; ++i) test(withHiddenField);
    jit.compile(test);
}

// CHECK-FUNCTION: hasField
// CHECK-PASS: frame initialization
// CHECK: CheckShape
// CHECK: Return (#true)
// CHECK-COUNT-0: ProbeHasOwnProperty

// CHECK-FUNCTION: hasLength
// CHECK-PASS: frame initialization
// CHECK: CheckShape
// CHECK: BranchPlainNamedObject
// CHECK: Return (#false)
// CHECK-COUNT-0: ProbeHasOwnProperty

// CHECK-FUNCTION: enumerableField
// CHECK-PASS: frame initialization
// CHECK: CheckShape
// CHECK: Return (#false)
// CHECK-COUNT-0: ProbePropertyIsEnumerable

function hasSeventh(o) {
    return Object.hasOwn(o, "7");
}
jit.prepare(hasSeventh);
for (let i = 0; i < 10; ++i) hasSeventh([0, 1, 2]);
jit.compile(hasSeventh);

// CHECK-FUNCTION: hasSeventh
// CHECK-PASS: frame initialization
// CHECK: ProbeHasOwnProperty ({{v[0-9]+}}, #7)

if (!hasSeventh({ 7: true }) || hasSeventh({ "07": true })) throw new Error("index key");

// A hole or an index past the end of an array can still name an inherited property.
const packed = [0, 1];
if (has(packed, "2")) throw new Error("unexpected third element");
Object.prototype[2] = 2;
if (!has(packed, "2")) throw new Error("missing third element");
delete Object.prototype[2];
if (has(packed, "2")) throw new Error("stale third element");

const holey = [0, , 2];
holey[10] = 10;
if (!has(holey, "0") || has(holey, "1") || !has(holey, "10") || has(holey, "11")) throw new Error("wrong index");
if (has(holey, "00") || has(holey, "-0")) throw new Error("non-canonical index");
Array.prototype[1] = 1;
if (!has(holey, "1")) throw new Error("missing inherited element");
Array.prototype.length = 0;
Object.setPrototypeOf(holey, new Proxy({}, { has: () => true }));
if (!has(holey, "11")) throw new Error("skipped proxy prototype");
