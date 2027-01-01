function getDescriptor(o, k) {
    return Object.getOwnPropertyDescriptor(o, k);
}

// Both results must survive a collection while the next descriptor is allocated.
for (let i = 0; i < 32; ++i) {
    const value = { i };
    const source = {
        x: value,
        get y() {
            return value;
        },
    };
    const data = Object.getOwnPropertyDescriptor(source, "x");
    const accessor = Object.getOwnPropertyDescriptor(source, "y");
    if (data.value !== value || accessor.get() !== value) throw Error("wrong descriptor");
}

for (let i = 0; i < 100; ++i) {
    const d = getDescriptor("abc", i % 3);
    if (d.value !== "abc"[i % 3] || d.writable || !d.enumerable || d.configurable) throw Error("wrong string element");
}
const symbol = Symbol();
for (const o of [
    "",
    "ab\u{1f642}c",
    1,
    true,
    1n,
    symbol,
    [],
    Object.freeze([1, , 2]),
    Object.seal([1, 2]),
    [3, 4],
    new Int16Array([3, 5]),
    new BigUint64Array([7n, 9n]),
]) {
    for (const k of [0, 1, "0", -0, "-0", -1, 3, 1n, symbol, "length", "size", "01"]) {
        const d = getDescriptor(o, k);
        console.log(d && String(d.value), d && d.writable, d && d.enumerable, d && d.configurable);
    }
}
function update(view) {
    const old = getDescriptor(view, 0)?.value;
    view[0] = 42;
    const value = getDescriptor(view, 0)?.value;
    return [old, value];
}
for (let i = 0; i < 100; ++i) {
    const r = update(new Uint8Array([i]));
    if (r[0] !== i || r[1] !== 42) throw Error("stale view");
}
function resize(view) {
    const d = getDescriptor(view, 0);
    view.buffer.resize(0);
    return [d?.value, getDescriptor(view, 0)?.value];
}
for (let i = 0; i < 100; ++i) {
    const b = new ArrayBuffer(8, { maxByteLength: 16 });
    const v = new Uint8Array(b);
    v[0] = i;
    const r = resize(v);
    if (r[0] !== i || r[1] !== undefined) throw Error("old bounds");
}
let keys = 0;
try {
    getDescriptor(null, {
        toString() {
            ++keys;
            return "1";
        },
    });
} catch (e) {
    console.log(e.name, keys);
}
console.log(
    getDescriptor("ab", {
        toString() {
            ++keys;
            return "1";
        },
    }).value,
    keys
);
