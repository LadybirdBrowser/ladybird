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
