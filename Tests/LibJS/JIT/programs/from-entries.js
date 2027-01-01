function convert(source) {
    return Object.fromEntries(source);
}
const symbol = Symbol();
for (let i = 0; i < 500; ++i) {
    const pairs = [
        ["a", i],
        ["b", i + 1],
        [symbol, 2 * i],
    ];
    const map = new Map(pairs);
    const set = new Set(pairs);
    const result = convert(i % 3 === 0 ? map : i % 3 === 1 ? set : pairs);
    if (result.a !== i || result.b !== i + 1 || result[symbol] !== 2 * i) throw new Error("incorrect entry");
}
const entries = [
    ["a", 1],
    ["b", 2],
];
entries[Symbol.iterator] = function* () {
    yield ["replacement", 3];
};
print(convert(entries).replacement);

let calls = 0;
const map = new Map([
    ["a", 1],
    [
        {
            toString() {
                ++calls;
                map.set("extra", 3);
                return "b";
            },
        },
        2,
    ],
]);
print(JSON.stringify(convert(map)));
print(calls);
const iterator = new Set(["a", "b", "c"]).entries();
iterator.next();
print(JSON.stringify(convert(iterator)));
print(iterator.next().done);
