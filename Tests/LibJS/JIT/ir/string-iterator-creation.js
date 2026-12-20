// A for-of loop over strings, whose GetIterator got String iterators, makes them through a runtime helper and
// steps them with the builtin next method, without calling %String.prototype%[@@iterator]. The slow path of
// GetIterator is cold.

function count(string) {
    let total = 0;
    for (const character of string) total += character.length;
    return total;
}
jit.prepare(count);
for (let i = 0; i < 10; ++i) count("ab\u{1F600}" + i);
jit.compile(count);
if (count("a\u{1F600}") !== 3) throw new Error("wrong iteration");

// CHECK-FUNCTION: count
// CHECK-PASS: frame initialization
// CHECK: BranchString
// CHECK: CallIntrinsic GetStringIterator
// CHECK-NOT: CallSlowPath GetIterator
// CHECK: CallIntrinsic StringIteratorStep
