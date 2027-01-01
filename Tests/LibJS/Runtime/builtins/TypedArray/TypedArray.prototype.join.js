test("numeric elements and separators", () => {
    const numbers = [NaN, -Infinity, -0, 0, 0.125, 1e-8, Infinity];
    for (const T of [Float16Array, Float32Array, Float64Array]) {
        const view = new T(numbers);
        for (const separator of ["", ",", "🙂", "\ud800"]) {
            expect(view.join(separator)).toBe(Array.from(view).join(separator));
        }
    }
    const integers = new BigUint64Array(new SharedArrayBuffer(32));
    integers.set([0n, 1n << 63n, 42n, -1n]);
    expect(integers.subarray(1).join()).toBe("9223372036854775808,42,18446744073709551615");
    expect(new BigInt64Array(integers.buffer, 8).join("/")).toBe("-9223372036854775808/42/-1");
});

test("separator conversion can change the length of the view", () => {
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    const view = new Uint8Array(buffer);
    view.set([1, 2, 3, 4]);
    expect(
        view.join({
            toString() {
                buffer.resize(2);
                return ":";
            },
        })
    ).toBe("1:2::");
    expect(
        view.join({
            toString() {
                buffer.resize(8);
                return ":";
            },
        })
    ).toBe("1:2");
    expect(
        view.join({
            toString() {
                detachArrayBuffer(buffer);
                return "-";
            },
        })
    ).toBe("-------");
});
