// Code that makes iterators through a runtime helper depends on the realm knowing that the iteration methods are its
// builtins. Code compiled before a method changes is discarded then, and compiled again without the helper call.

const builtinStringIterator = String.prototype[Symbol.iterator];

function countCharacters(string) {
    let total = 0;
    for (const character of string) total += character.length;
    return total;
}
jit.prepare(countCharacters);
for (let i = 0; i < 10; ++i) countCharacters("ab" + i);
jit.compile(countCharacters);
String.prototype[Symbol.iterator] = function () {
    return builtinStringIterator.call(this);
};
if (jit.discardCount(countCharacters) !== 1) throw new Error("The code was not discarded");
if (countCharacters("abc") !== 3) throw new Error("wrong iteration");
jit.compile(countCharacters);
String.prototype[Symbol.iterator] = builtinStringIterator;

// CHECK-FUNCTION: countCharacters
// CHECK-PASS: graph building
// CHECK-NOT: CallIntrinsic GetStringIterator
// CHECK: CallSlowPath GetIterator

// Destructuring and a loop that breaks get Map iterators through the runtime too, and are discarded with the others
// when the method changes below.
function firstAndBreak(map) {
    const [first] = map;
    for (const entry of map) {
        if (entry !== undefined) break;
    }
    return first;
}
jit.prepare(firstAndBreak);
for (let i = 0; i < 10; ++i) firstAndBreak(new Map([[i, i]]));
jit.compile(firstAndBreak);
if (firstAndBreak(new Map([[1, 2]]))[1] !== 2) throw new Error("wrong first entry");

// CHECK-FUNCTION: firstAndBreak
// CHECK-PASS: graph building
// CHECK-COUNT-2: CallIntrinsic GetMapIterator
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative

const builtinMapIterator = Map.prototype[Symbol.iterator];

function countEntries(map) {
    let total = 0;
    for (const entry of map) total += entry.length;
    return total;
}
jit.prepare(countEntries);
for (let i = 0; i < 10; ++i) countEntries(new Map([[i, i]]));
jit.compile(countEntries);
Map.prototype[Symbol.iterator] = function () {
    return builtinMapIterator.call(this);
};
if (jit.discardCount(countEntries) !== 1) throw new Error("The code was not discarded");
if (jit.discardCount(firstAndBreak) !== 1) throw new Error("The code of firstAndBreak was not discarded");
if (countEntries(new Map([[1, 2]])) !== 2) throw new Error("wrong iteration");
jit.compile(countEntries);
Map.prototype[Symbol.iterator] = builtinMapIterator;

// CHECK-FUNCTION: countEntries
// CHECK-PASS: graph building
// CHECK-NOT: CallIntrinsic GetMapIterator
// CHECK: CallSlowPath GetIterator
