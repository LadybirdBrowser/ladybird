// A for-of loop over strings keeps the string and index in registers.
// The slow path of GetIterator is cold.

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
// CHECK-COUNT-0: CallIntrinsic GetStringIterator
// CHECK-NOT: CallSlowPath GetIterator
// CHECK: LoadStringCodeUnit
// CHECK: SingleCharacterString

function firstCharacter(string) {
    const [first] = string;
    return first;
}
jit.prepare(firstCharacter);
for (let i = 0; i < 10; ++i) firstCharacter("abc" + i);
jit.compile(firstCharacter);
if (firstCharacter("😃x") !== "😃") throw new Error("wrong first character");

// CHECK-FUNCTION: firstCharacter
// CHECK-PASS: graph building
// CHECK: CallSlowPath IteratorNextUnpack
// CHECK: BranchString
// CHECK: BranchNonNegativeInt32
// CHECK: AssumeValid

function bySymbol(text, key) {
    return text[key]();
}
jit.prepare(bySymbol);
for (let i = 0; i < 10; ++i) bySymbol("abc", Symbol.iterator);
jit.compile(bySymbol);

// CHECK-FUNCTION: bySymbol
// CHECK-PASS: graph building
// CHECK: CheckString
// CHECK: CheckValue
// CHECK: AssumeValid
// CHECK: CallIntrinsic GetStringIterator
// CHECK-COUNT-0: ProbeKeyedCache
// CHECK-COUNT-0: CallSlowPath GetByValue

console.log(bySymbol("ab", Symbol.iterator).next().value);

function firstValue(text) {
    return text[Symbol.iterator]().next().value;
}
function firstDone(text) {
    return text[Symbol.iterator]().next().done;
}
for (const read of [firstValue, firstDone]) {
    jit.prepare(read);
    for (let i = 0; i < 10; ++i) read("abc");
    jit.compile(read);
}

// CHECK-FUNCTION: firstValue
// CHECK-PASS: graph building
// CHECK: AssumeValid
// CHECK: LoadStringCodePoint
// CHECK: CallIntrinsic StringIteratorFirst
// CHECK: SingleCharacterString
// CHECK-COUNT-0: CallIntrinsic GetStringIterator
// CHECK-COUNT-0: CallIntrinsic StringIteratorStep

// CHECK-FUNCTION: firstDone
// CHECK-PASS: graph building
// CHECK: AssumeValid
// CHECK: StringLength
// CHECK: Int32StrictlyEquals
// CHECK-COUNT-0: LoadStringCodePoint
// CHECK-COUNT-0: CallIntrinsic GetStringIterator
// CHECK-COUNT-0: CallIntrinsic StringIteratorStep

console.log(firstValue("😃!"), firstValue(""), firstDone(""), firstDone("a"));
