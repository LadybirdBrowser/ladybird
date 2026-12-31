// Code gets the watchpoint sets and next methods of the iteration of Maps, Sets, strings and array iterators only where
// a loop got iterators of that kind, so that compiling code that iterates none of them makes nothing for them. A loop
// that got only arrays when it was compiled first, before the realm made any Map or Set, gets the cases of the kinds
// it got since when it is compiled again.

function sum(iterable) {
    let total = 0;
    for (const value of iterable) total += value;
    return total;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum([i, 1]);
jit.compile(sum);
if (sum([1, 2, 3]) !== 6) throw new Error("wrong sum of an array");

const map = new Map([
    ["a", 1],
    ["b", 2],
]);
const set = new Set([3, 4]);
if (sum(map.values()) !== 3) throw new Error("wrong sum of Map values in code compiled before the Map");
if (sum(set) !== 7) throw new Error("wrong sum of a Set in code compiled before the Set");

jit.discard(sum);
for (let i = 0; i < 10; ++i) {
    sum(map.values());
    sum(set);
    sum("12");
    sum([1, 2].values());
}
jit.compile(sum);
if (sum(map.values()) !== 3) throw new Error("wrong sum of Map values");
if (sum(set) !== 7) throw new Error("wrong sum of a Set");
if (sum("12") !== "012") throw new Error("wrong sum of a string");
if (sum([5, 6].values()) !== 11) throw new Error("wrong sum of an array iterator");
if (sum([7, 8]) !== 15) throw new Error("wrong sum of an array");

// CHECK-FUNCTION: sum
// CHECK-PASS: graph building
// CHECK-COUNT-0: CallIntrinsic GetStringIterator
// CHECK: OpenArrayIteration
// CHECK: CallIntrinsic GetMapIterator
// CHECK: CallIntrinsic GetSetIterator
// CHECK: CallIntrinsic GetArrayIterator
// CHECK: LoadStringCodeUnit
// CHECK: CallIntrinsic MapIteratorStep
// CHECK: CallIntrinsic SetIteratorStep
// CHECK: CallIntrinsic StringIteratorStep
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: CallNative
