// The tests of a `switch` over integer constants become one switch.
function dense(x) {
    switch (x | 0) {
        case 4:
            return 40;
        case 1:
        case 2:
            return 12;
        case 7:
            return 70;
        case 5:
            return 50;
        case 9:
            return 90;
        default:
            return -1;
    }
}
// Cases that are far apart are searched for.
function sparse(x) {
    switch (x | 0) {
        case 2147483647:
            return 1;
        case -2147483648:
            return 2;
        case 0:
            return 3;
        case 1000000:
            return 4;
        case -5000:
            return 5;
        case 77:
            return 6;
    }
    return 0;
}
// A few cases far from the others do not keep those from having a table.
function mixed(x) {
    let result = 0;
    for (let i = 0; i < 3; ++i) {
        switch ((x + i) | 0) {
            case -2:
                result += 1;
                break;
            case -1:
                result += 10;
                break;
            case 0:
                result += 100;
            case 1:
                result += 1000;
                break;
            case 2:
                result += 10000;
                break;
            case 3:
                continue;
            case 65408:
                result = -result;
                break;
        }
        result += 1000000;
    }
    return result;
}
function few(x) {
    switch (x | 0) {
        case 1:
            return 10;
        case 2:
            return 20;
        case 3:
            return 30;
    }
    return 0;
}
// The first of two cases for the same value is the one that runs.
function duplicate(x) {
    switch (x | 0) {
        case 1:
            return 10;
        case 2:
            return 20;
        case 3:
            return 30;
        case 2:
            return 40;
        case 4:
            return 50;
        case 5:
            return 60;
    }
    return 0;
}
function otherValues(x) {
    switch (x) {
        case 1:
            return "a";
        case 2:
            return "b";
        case 3:
            return "c";
        case 4:
            return "d";
        case 5:
            return "e";
    }
    return "none";
}
// Tests that no value got to yet are part of the switch too.
function partlySeen(x) {
    switch (x | 0) {
        case 1:
            return 10;
        case 2:
            return 20;
        case 3:
            return 30;
        case 4:
            return 40;
        case 5:
            return 50;
        case 6:
            return 60;
    }
    return 0;
}

const inputs = [
    -2147483648, -2147483647, -5001, -5000, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 76, 77, 78, 65405,
    65406, 65407, 65408, 65409, 999999, 1000000, 2147483646, 2147483647,
];
const functions = [dense, sparse, mixed, few, duplicate, otherValues];
const expected = functions.map(f => inputs.map(x => f(x)));
for (const f of functions) {
    jit.prepare(f);
    for (let i = 0; i < 3; ++i) for (const x of inputs) f(x);
    jit.compile(f);
}

jit.prepare(partlySeen);
for (let i = 0; i < 100; ++i) partlySeen(1 + (i % 2));
jit.compile(partlySeen);

// CHECK-FUNCTION: dense
// CHECK-PASS: frame initialization
// CHECK: Int32Switch ({{v[0-9]+}}) [1 -> [[ONE:b[0-9]+]], 2 -> {{b[0-9]+}}, 4 -> {{b[0-9]+}}, 5 -> {{b[0-9]+}}, 7 -> {{b[0-9]+}}, 9 -> {{b[0-9]+}}], {{b[0-9]+}}

// CHECK-FUNCTION: sparse
// CHECK-PASS: frame initialization
// CHECK: Int32Switch ({{v[0-9]+}}) [-2147483648 -> {{b[0-9]+}}, -5000 -> {{b[0-9]+}}, 0 -> {{b[0-9]+}}, 77 -> {{b[0-9]+}}, 1000000 -> {{b[0-9]+}}, 2147483647 -> {{b[0-9]+}}], {{b[0-9]+}}

// CHECK-FUNCTION: mixed
// CHECK-PASS: frame initialization
// CHECK: Int32Switch

// CHECK-FUNCTION: few
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: Int32Switch

// CHECK-FUNCTION: duplicate
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: Int32Switch

// CHECK-FUNCTION: partlySeen
// CHECK-PASS: frame initialization
// CHECK: Int32Switch ({{v[0-9]+}}) [1 -> {{b[0-9]+}}, 2 -> {{b[0-9]+}}, 3 -> {{b[0-9]+}}, 4 -> {{b[0-9]+}}, 5 -> {{b[0-9]+}}, 6 -> {{b[0-9]+}}], {{b[0-9]+}}

functions.forEach((f, index) =>
    inputs.forEach((x, position) => {
        if (f(x) !== expected[index][position]) throw new Error(`${f.name}(${x}) is ${f(x)}`);
    })
);
for (let x = 0; x < 8; ++x) if (partlySeen(x) !== (x < 7 ? x * 10 : 0)) throw new Error(`partlySeen(${x})`);
if (otherValues("1") !== "none" || otherValues(1.5) !== "none" || otherValues(3) !== "c") throw new Error("types");
