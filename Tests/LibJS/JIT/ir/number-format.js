// Number.prototype.toFixed, toPrecision and toExponential of numbers call their runtime helpers, without a native
// frame, also where the digit count is absent. Rare inputs, like a digit count out of range, take the slow path of the
// call and leave the site its fast path.

function format(x, digits) {
    return x.toFixed(digits) + x.toPrecision(digits + 1) + x.toExponential(digits) + x.toExponential();
}
jit.prepare(format);
for (let i = 0; i < 10; ++i) format(i * 0.25, 2);
jit.compile(format);

// CHECK-FUNCTION: format
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic NumberPrototypeToFixed ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic NumberPrototypeToPrecision ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic NumberPrototypeToExponential ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic NumberPrototypeToExponential ({{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

if (format(1.005, 2) !== "1.001.001.00e+01.005e+0") throw new Error("wrong format: " + format(1.005, 2));
try {
    format(1.5, 101);
    throw new Error("no RangeError");
} catch (e) {
    if (!(e instanceof RangeError)) throw e;
}
if (format(-0.000123, 3) !== "-0.000-0.0001230-1.230e-4-1.23e-4") throw new Error("wrong small format");
if (!jit.isCompiled(format) || jit.discardCount(format) !== 0 || jit.exitSites(format).length !== 0)
    throw new Error("the site lost its fast path");

// Number objects are numbers to the helpers, and the absent digit count of toPrecision is ToString of the number.
function boxed(x) {
    return new Number(x).toFixed(1) + x.toPrecision();
}
jit.prepare(boxed);
for (let i = 0; i < 10; ++i) boxed(i + 0.5);
jit.compile(boxed);

// CHECK-FUNCTION: boxed
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic NumberPrototypeToFixed
// CHECK: CallIntrinsic NumberPrototypeToPrecision ({{v[0-9]+}}, #empty)
// NB: The one native call is the construct of the Number object.
// CHECK-COUNT-1: CallNative

if (boxed(1.25) !== "1.31.25") throw new Error("wrong boxed format: " + boxed(1.25));
