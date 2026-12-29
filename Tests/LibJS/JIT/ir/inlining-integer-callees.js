// A callee that mostly computes with integers is inlined although it has many
// instructions, as few of them take more than one machine instruction. One
// with more instructions of other kinds is not, although it would be if its
// instructions counted the same, and neither is one whose integers were
// strings.

const source = `return function mix(a, b) {
    "use strict";
    a = a | 0;
    b = b | 0;
    let c = 0;
    let d = 0;
    c = ((a << 3) ^ (b >>> 5)) | 0;
    d = ((c & 255) | (a << 8)) | 0;
    c = ((d >> 2) ^ (c << 1)) | 0;
    d = ((d & 15) | (c >> 4)) | 0;
    c = ((c << 7) ^ (d >>> 9)) | 0;
    d = ((d << 2) ^ (c & 4095)) | 0;
    c = ((c >> 3) | (d << 5)) | 0;
    d = ((d >>> 1) ^ (c & 65535)) | 0;
    return (c ^ d) | 0;
};`;
const mix = new Function(source)();
const mixStrings = new Function(source)();

function sumFields(o) {
    "use strict";
    const a = o.a | 0,
        b = o.b | 0,
        c = o.c | 0,
        d = o.d | 0,
        e = o.e | 0,
        f = o.f | 0;
    const g = o.g | 0,
        h = o.h | 0,
        i = o.i | 0,
        j = o.j | 0,
        k = o.k | 0,
        l = o.l | 0;
    return a + b + c + d + e + f + g + h + i + j + k + l;
}

function callsAll(x, o, s) {
    return mix(x, 7) + sumFields(o) + mixStrings(s, s);
}

const object = { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: 8, i: 9, j: 10, k: 11, l: 12 };
for (const f of [mix, mixStrings, sumFields, callsAll]) jit.prepare(f);
for (let i = 0; i < 10; ++i) callsAll(i, object, "12");
jit.compile(callsAll);

// CHECK-FUNCTION: callsAll
// CHECK-PASS: graph building
// CHECK: Int32LeftShift
// CHECK-COUNT-2: CallDirect
