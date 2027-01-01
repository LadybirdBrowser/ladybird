// Object.prototype.toString through Function.prototype.call calls its runtime helper, which answers undefined, null,
// strings, numbers, booleans, symbols and bigints without exits, like objects.

const objectToString = Object.prototype.toString;
function tagOf(value) {
    return objectToString.call(value);
}
jit.prepare(tagOf);
const values = [{}, "a", 1, 1.5, true, undefined, null, Symbol("s"), 10n];
for (let i = 0; i < 10; ++i) for (const value of values) tagOf(value);
jit.compile(tagOf);
const tags = values.map(tagOf).join();
if (
    tags !==
    "[object Object],[object String],[object Number],[object Number],[object Boolean],[object Undefined],[object Null],[object Symbol],[object BigInt]"
)
    throw new Error("wrong tags: " + tags);
if (jit.exitCount(tagOf) !== 0) throw new Error("primitives exited");

// CHECK-FUNCTION: tagOf
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ObjectPrototypeToString
// CHECK-COUNT-0: CallNative
