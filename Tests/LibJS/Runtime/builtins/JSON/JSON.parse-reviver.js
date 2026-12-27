test("basic functionality", () => {
    let string = `{"var1":10,"var2":"hello","var3":{"nested":5}}`;

    let object = JSON.parse(string, (key, value) => (typeof value === "number" ? value * 2 : value));
    expect(object).toEqual({ var1: 20, var2: "hello", var3: { nested: 10 } });

    object = JSON.parse(string, (key, value) => (typeof value === "number" ? undefined : value));
    expect(object).toEqual({ var2: "hello", var3: {} });
});

test("reviver context exposes source text of primitive values", () => {
    const sources = [];
    JSON.parse('[1.5, "a", true, null, {"x": 2}]', function (key, value, context) {
        expect(typeof context).toBe("object");
        expect(Object.getPrototypeOf(context)).toBe(Object.prototype);
        sources.push(context.source);
        return value;
    });
    // Primitives carry their matched source text; arrays/objects have no source.
    expect(sources).toEqual(["1.5", '"a"', "true", "null", "2", undefined, undefined]);
});

test("reviver context preserves non-ASCII source text", () => {
    const sources = [];
    JSON.parse('["é", "\\u00e9", "😀"]', function (key, value, context) {
        if (key !== "") sources.push(context.source);
        return value;
    });
    expect(sources).toEqual(['"é"', '"\\u00e9"', '"😀"']);
});

test("reviver context preserves source text around lone surrogates", () => {
    const sources = [];
    JSON.parse('["é", "\uD800", "日\uDC00本", 2]', function (key, value, context) {
        if (key !== "") sources.push(context.source);
    });
    expect(sources).toEqual(['"é"', '"\uD800"', '"日\uDC00本"', "2"]);
});

test("reviver source ranges follow nested values and duplicate keys in repeated objects", () => {
    for (const prefix of ["a", "é", "日", "😀", "\uD800"]) {
        const row = '{"name":"' + prefix + '\\u0000","1":42,"x":[{"ok":1.00}],"\\u0031":-0E+01}';
        const sources = [];
        const result = JSON.parse("[" + Array(10).fill(row).join(",") + "]", (key, value, context) => {
            if (Object.hasOwn(context, "source")) sources.push([key, context.source]);
            return value;
        });
        expect(sources).toHaveLength(30);
        for (let i = 0; i < result.length; ++i) {
            expect(sources.slice(3 * i, 3 * i + 3)).toEqual([
                ["1", "-0E+01"],
                ["name", '"' + prefix + '\\u0000"'],
                ["ok", "1.00"],
            ]);
            expect(Object.is(result[i][1], -0)).toBeTrue();
        }
    }
});

test("same keys with different subtrees retain independent reviver records", () => {
    const items = [];
    for (let i = 0; i < 32; ++i) {
        const children = Array.from({ length: i % 5 }, (_, j) => '{"i":' + j + "}");
        items.push('{"a":' + i + '.0,"children":[' + children.join(",") + '],"b":' + i + "e0}");
    }
    const visits = [];
    JSON.parse("[" + items.join(",") + "]", function (key, value, context) {
        if (key === "a" || key === "b") visits.push([key, context.source]);
        if (key === "0" && this.length === items.length) {
            delete this[1].a;
            this[1].a = 1;
            this[2].other = 3;
        }
        return value;
    });
    const expected = items.flatMap((_, i) => {
        const entries = [
            ["a", i + ".0"],
            ["b", i + "e0"],
        ];
        return i === 1 ? entries.reverse() : entries;
    });
    expect(visits).toEqual(expected);
});

test("reviver source ranges skip removed subtrees and ignore new array elements", () => {
    const visits = [];
    JSON.parse('[0,[1.00,{"x":4}],[-0],2e+2]', function (key, value, context) {
        if (typeof value !== "number") return value;
        if (Object.is(value, 0)) {
            this[1].length = 1;
            this[2].push(4);
        }
        visits.push([key, context.source]);
        return value;
    });
    expect(visits).toEqual([
        ["0", "0"],
        ["0", "1.00"],
        ["0", "-0"],
        ["1", undefined],
        ["3", "2e+2"],
    ]);
});

test("invalid text is rejected before the first reviver call", () => {
    let calls = 0;
    for (const text of ['{"a":1}x', '["é",1,]', '["\uD800","\\u20z0"]', '["😀",1e-]', '"a\u0000b"']) {
        expect(() => JSON.parse(text, () => ++calls)).toThrow(SyntaxError);
    }
    expect(calls).toBe(0);
});

test("each reviver receives a fresh ordinary context with a writable source", () => {
    const contexts = [];
    const result = JSON.parse('{"999":-0,"1000":42,"4294967294":"foo","4294967295":[]}', (key, value, context) => {
        expect(typeof key).toBe("string");
        expect(Object.getPrototypeOf(context)).toBe(Object.prototype);
        expect(Object.hasOwn(context, "seen")).toBeFalse();
        contexts.push([key, Object.getOwnPropertyDescriptor(context, "source")]);
        context.seen = true;
        context.source = "changed";
        return value;
    });
    const descriptor = value => ({ value, configurable: true, enumerable: true, writable: true });
    expect(contexts).toEqual([
        ["999", descriptor("-0")],
        ["1000", descriptor("42")],
        ["4294967294", descriptor('"foo"')],
        ["4294967295", undefined],
        ["", undefined],
    ]);
    expect(Object.is(result[999], -0)).toBeTrue();
});

test("matching the original value distinguishes signed zero and compares strings by value", () => {
    const sources = [];
    JSON.parse('[0,-0,0,"a long string with \\u00e9 in it"]', function (key, value, context) {
        if (key === "0") {
            this[1] = 0;
            this[2] = -0;
            this[3] = ["a long string", "with é in it"].join(" ");
        } else if (key !== "") {
            sources.push(context.source);
        }
        return value;
    });
    expect(sources).toEqual([undefined, undefined, '"a long string with \\u00e9 in it"']);
});

test("reviver context has no source for forward-modified values", () => {
    const result = JSON.parse("[1, 2]", function (key, value, { source }) {
        if (key === "0") this[1] = { injected: true };
        else if (key !== "") expect(source).toBeUndefined();
        return this[key];
    });
    expect(result).toEqual([1, { injected: true }]);
});

test("reviver that inserts a deeply nested value throws instead of exhausting the stack", () => {
    let replacement = {};
    for (let i = 0; i < 1000000; ++i) replacement = { child: replacement };

    expect(() => {
        JSON.parse("[0, 0]", function (key, value) {
            if (key === "0") this[1] = replacement;
            return value;
        });
    }).toThrowWithMessage(InternalError, "Call stack size limit exceeded");
});

test("the last duplicate supplies the value and source at the first key's position", () => {
    for (const count of [2, 16, 17, 128, 40000]) {
        const fields = Array.from({ length: count }, (_, i) => `"k${i}":${i}`);
        const text = `{${fields.join(",")},"\\u006b0":1.00,"k1":2e0}`;
        const visits = [];
        let calls = 0;
        const result = JSON.parse(text, (key, value, { source }) => {
            if (key !== "" && calls++ < 2) visits.push([key, value, source]);
            return value;
        });
        expect(calls).toBe(count);
        expect(visits).toEqual([
            ["k0", 1, "1.00"],
            ["k1", 2, "2e0"],
        ]);
        expect(result.k0).toBe(1);
        expect(result.k1).toBe(2);
    }
});

test("a reviver can replace the descriptor of the property being visited", () => {
    for (const text of ['{"a":1,"b":2,"c":3}', "[1,2,3]"]) {
        const result = JSON.parse(text, function (key, value) {
            if (value === 1) {
                Object.defineProperty(this, key, {
                    configurable: true,
                    get() {
                        throw new Error("writing the result must not call this getter");
                    },
                });
            } else if (value === 2) {
                Object.defineProperty(this, key, { writable: false, enumerable: false });
            } else if (value === 3) {
                Object.defineProperty(this, key, { configurable: false, value: 4, writable: false });
            }
            return value;
        });
        const [first, second, third] = Object.keys(result);
        expect(result[first]).toBe(1);
        expect(result[second]).toBe(2);
        expect(result[third]).toBe(4);
        expect(Object.getOwnPropertyDescriptor(result, second)).toEqual({
            value: 2,
            writable: true,
            enumerable: true,
            configurable: true,
        });
    }
});

test("reviver reads, writes and deletes through a replacement proxy", () => {
    for (const target of [{ x: 1, y: 2 }, [1, 2]]) {
        const calls = [];
        const proxy = new Proxy(target, {
            get(target, key) {
                calls.push("get " + key);
                return target[key];
            },
            defineProperty(target, key, descriptor) {
                calls.push("define " + key + " " + descriptor.value);
                return false;
            },
            deleteProperty(target, key) {
                calls.push("delete " + key);
                return false;
            },
        });
        const result = JSON.parse("[0,{}]", function (key, value, context) {
            if (value === 0) this[1] = proxy;
            if (this === proxy) {
                expect(Object.hasOwn(context, "source")).toBeFalse();
                if (value === 2) return undefined;
            }
            return value;
        });
        expect(result[1]).toBe(proxy);
        expect(calls).toEqual(
            Array.isArray(target)
                ? ["get length", "get 0", "define 0 1", "get 1", "delete 1"]
                : ["get x", "define x 1", "get y", "delete y"]
        );
    }
});

test("reviver snapshots enumerable string keys before a later getter changes the object", () => {
    const visits = [];
    const result = JSON.parse('[0,{"first":1,"second":2,"last":3}]', function (key, value, context) {
        if (value === 0) {
            const object = this[1];
            object[Symbol()] = 42;
            Object.defineProperty(object, "hidden", { value: 11 });
            Object.defineProperty(object, "first", {
                enumerable: true,
                configurable: true,
                get() {
                    delete object.second;
                    object.added = 4;
                    Object.defineProperty(object, "last", { enumerable: false });
                    return 1;
                },
            });
        } else if (key !== "" && !Array.isArray(this)) {
            visits.push([key, value, context.source]);
        }
        return value;
    });
    expect(visits).toEqual([
        ["first", 1, "1"],
        ["second", undefined, undefined],
        ["last", 3, "3"],
    ]);
    expect(Object.keys(result[1])).toEqual(["first", "last", "added"]);
});

test("reviver matches sources by key after changes to the holder", () => {
    for (const count of [0, 128]) {
        const extra = Array.from({ length: count }, (_, i) => `,"k${i}":0`).join("");
        const text = `{"start":0,"changed":1,"deleted":2,"child":{"x":3${extra}}${extra},"same":4.0}`;
        const visits = [];
        const result = JSON.parse(text, function (key, value, { source }) {
            if (key === "start") {
                this.changed = 9;
                delete this.deleted;
                this.added = 10;
                this.child.newKey = 11;
                this.same = 4;
            } else if (key && key !== "child" && !key.startsWith("k")) {
                visits.push([key, value, source]);
            }
            return value;
        });
        expect(visits).toEqual([
            ["changed", 9, undefined],
            ["deleted", undefined, undefined],
            ["x", 3, "3"],
            ["newKey", 11, undefined],
            ["same", 4, "4.0"],
        ]);
        expect(result.added).toBe(10);
        expect(result).not.toHaveProperty("deleted");
    }
});
