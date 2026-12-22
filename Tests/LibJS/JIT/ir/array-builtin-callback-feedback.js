// An inlined builtin's call of its callback assumes only what its call site saw it pass, not what the builtin's own
// feedback saw from its other callers. Here filter's own feedback saw only parseFloat, a raw native function, and
// the compiled site only ever passed a bound function, with empty arrays.

const boundScale = function (x) {
    return x * this.scale;
}.bind({ scale: 3 });
function filterParseFloat(xs) {
    return xs.filter(parseFloat);
}
function filterWith(xs, callback) {
    return xs.filter(callback);
}
jit.prepare(filterWith);
for (let i = 0; i < 10; ++i) {
    filterParseFloat(["1.5", "0"]);
    filterWith([], boundScale);
}
jit.compile(filterWith);
if (filterWith([1, 0, 2], boundScale).join() !== "1,2") throw new Error("wrong bound calls");
if (filterWith(["0", "2.5"], parseFloat).join() !== "2.5") throw new Error("wrong native calls");

// CHECK-FUNCTION: filterWith
// CHECK-PASS: graph building
// CHECK: CallSlowPath Call @
// CHECK-COUNT-0: calling native
// CHECK-COUNT-0: CallNative
