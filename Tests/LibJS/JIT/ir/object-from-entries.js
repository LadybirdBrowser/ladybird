// The helper reads pair elements, maps and sets. Consuming an iterator also writes its done flag.
function fromPairs(pairs) {
    return Object.fromEntries(pairs);
}
function changePair(pairs, pair, value) {
    const before = Object.fromEntries(pairs);
    pair[1] = value;
    return Object.fromEntries(pairs).a - before.a;
}
function changeMap(map, value) {
    const before = Object.fromEntries(map);
    map.set("a", value);
    return Object.fromEntries(map).a - before.a;
}
function consume(iterator) {
    const before = Object.fromEntries(iterator);
    const after = Object.fromEntries(iterator);
    return before.a === 1 && after.a === undefined && iterator.next().done;
}

const pair = ["a", 0];
const pairs = [pair];
const map = new Map(pairs);
jit.prepare(fromPairs);
jit.prepare(changePair);
jit.prepare(changeMap);
jit.prepare(consume);
for (let i = 1; i <= 10; ++i) {
    fromPairs(pairs);
    changePair(pairs, pair, i);
    changeMap(map, i);
    consume(new Map([["a", 1]]).entries());
}
jit.compile(fromPairs);
jit.compile(changePair);
jit.compile(changeMap);
jit.compile(consume);

if (fromPairs(pairs).a !== 10 || changePair(pairs, pair, 20) !== 10 || changeMap(map, 17) !== 7)
    throw new Error("stale entries");
if (!consume(new Map([["a", 1]]).entries())) throw new Error("iterator not consumed");
if (fromPairs(new Set(pairs)).a !== 20) throw new Error("wrong set entry");

let calls = 0;
const observable = [
    ["a", 1],
    {
        get 0() {
            ++calls;
            return "b";
        },
        1: 2,
    },
];
if (fromPairs(observable).b !== 2 || calls !== 1) throw new Error("repeated getter");

// CHECK-FUNCTION: fromPairs
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectFromEntries
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: changePair
// CHECK-PASS: frame initialization
// CHECK-COUNT-2: CallIntrinsic ObjectFromEntries

// CHECK-FUNCTION: changeMap
// CHECK-PASS: frame initialization
// CHECK-COUNT-2: CallIntrinsic ObjectFromEntries

// CHECK-FUNCTION: consume
// CHECK-PASS: frame initialization
// CHECK-COUNT-2: CallIntrinsic ObjectFromEntries
