// JIT code allocates the objects of object literals itself, with the shape the
// literal had before, and stores their properties straight into place. These
// tests run every function many times, so that with a low JIT threshold they
// are compiled after their literals cached a shape.

const iterations = 100;

describe("object literals in JIT code", () => {
    test("properties in order, empty literals and nested literals", () => {
        function make(a, b) {
            return { x: a, y: b, sum: a + b };
        }
        function empty() {
            return {};
        }
        function nested(i) {
            return { name: "if", hash: {}, data: i, loc: { start: { line: i, column: 2 }, end: { line: 3 } } };
        }
        for (let i = 0; i < iterations; ++i) {
            const object = make(i, 2);
            expect(Object.keys(object)).toEqual(["x", "y", "sum"]);
            expect(object.sum).toBe(i + 2);
            const blank = empty();
            expect(Object.keys(blank)).toEqual([]);
            expect(Object.getPrototypeOf(blank)).toBe(Object.prototype);
            blank.added = i;
            expect(blank.added).toBe(i);
            const tree = nested(i);
            expect(tree.loc.start.line).toBe(i);
            expect(tree.loc.end.line).toBe(3);
            expect(tree.hash).not.toBe(nested(i).hash);
        }
    });

    test("duplicate keys and literals with more properties than fit inline", () => {
        function duplicate(i) {
            return { a: 1, b: 2, a: i };
        }
        function wide(i) {
            return {
                p0: i,
                p1: i + 1,
                p2: i + 2,
                p3: i + 3,
                p4: i + 4,
                p5: i + 5,
                p6: i + 6,
                p7: i + 7,
                p8: i + 8,
                p9: i + 9,
                p10: i + 10,
                p11: i + 11,
                p12: i + 12,
                p13: i + 13,
                p14: i + 14,
                p15: i + 15,
                p16: i + 16,
                p17: i + 17,
            };
        }
        for (let i = 0; i < iterations; ++i) {
            const object = duplicate(i);
            expect(Object.keys(object)).toEqual(["a", "b"]);
            expect(object.a).toBe(i);
            const big = wide(i);
            expect(Object.keys(big).length).toBe(18);
            for (let j = 0; j < 18; ++j) expect(big["p" + j]).toBe(i + j);
            big.extra = 1;
            expect(big.extra).toBe(1);
        }
    });

    test("growing a wide literal before and after the first indexed element", () => {
        for (const width of [15, 16, 17, 64]) {
            const names = Array.from({ length: width }, (_, index) => "p" + index);
            const properties = names.map((name, index) => name + ": value + " + index).join();
            const make = new Function("value", `return { ${properties} };`);
            for (let i = 0; i < iterations; ++i) {
                const object = make(i);
                if (i % 2) object[0] = i;
                object.extra = i;
                object[0] = i + 1;
                if (i === iterations - 1) gc();
                expect(object[0]).toBe(i + 1);
                expect(object.extra).toBe(i);
                for (let j = 0; j < width; ++j) expect(object[names[j]]).toBe(i + j);
            }
        }
    });

    test("calls, collections and exceptions while a literal is initialized", () => {
        function value(i) {
            gc();
            if (i === 77) throw new Error("boom");
            return [i];
        }
        function make(i) {
            return { before: i, during: value(i), after: { i } };
        }
        for (let i = 0; i < iterations; ++i) {
            if (i === 77) {
                expect(() => make(i)).toThrowWithMessage(Error, "boom");
                continue;
            }
            const object = make(i);
            expect(object.before).toBe(i);
            expect(object.during[0]).toBe(i);
            expect(object.after.i).toBe(i);
        }
    });

    test("methods, getters and later changes to the objects", () => {
        const base = {
            greet() {
                return "base";
            },
        };
        function make(i) {
            const object = {
                value: i,
                greet() {
                    return super.greet() + this.value;
                },
            };
            Object.setPrototypeOf(object, base);
            return object;
        }
        function withGetter(i) {
            return {
                value: i,
                get twice() {
                    return this.value * 2;
                },
            };
        }
        for (let i = 0; i < iterations; ++i) {
            const object = make(i);
            expect(object.greet()).toBe("base" + i);
            delete object.value;
            expect(object.value).toBeUndefined();
            expect(withGetter(i).twice).toBe(2 * i);
            const frozen = Object.freeze({ a: i, b: i });
            expect(Object.isFrozen(frozen)).toBeTrue();
            expect(Object.isFrozen({ a: i, b: i })).toBeFalse();
        }
    });

    test("plain properties in front of other members", () => {
        const key = "computed";
        const literals = [
            [(i, o) => ({ a: i, b: 1, ...o }), i => ({ a: i, b: 1, p: i, q: 2 })],
            [(i, o) => ({ a: i, b: 1, ...o, c: 3 }), i => ({ a: i, b: 1, p: i, q: 2, c: 3 })],
            [(i, o) => ({ p: 7, b: 1, ...o, b: i }), i => ({ p: i, b: i, q: 2 })],
            [(i, o) => ({ a: 1, a: i, ...o, a: 5 }), i => ({ a: 5, p: i, q: 2 })],
            [
                (i, o) => ({ a: { x: i, ...o }, b: [{ y: i, ...o }], ...o }),
                i => {
                    const inner = { p: i, q: 2 };
                    return { a: { x: i, ...inner }, b: [{ y: i, ...inner }], ...inner };
                },
            ],
            [(i, o) => ({ a: i, b: 1, [key]: o.p, c: 2 }), i => ({ a: i, b: 1, computed: i, c: 2 })],
            [(i, o) => ({ a: i, 1: o.q, 0: 1, c: 2 }), i => ({ 0: 1, 1: 2, a: i, c: 2 })],
            [(i, o) => ({ a: i, ...null, ...undefined, ...o }), i => ({ a: i, p: i, q: 2 })],
            [(i, o) => ({ a: i, b: 1, 2: o.q, ...o }), i => ({ 2: 2, a: i, b: 1, p: i, q: 2 })],
        ];
        for (const [make, expected] of literals) {
            for (let i = 0; i < iterations; ++i) {
                const object = make(i, { p: i, q: 2 });
                expect(Object.keys(object)).toEqual(Object.keys(expected(i)));
                expect(object).toEqual(expected(i));
            }
        }
    });

    test("methods, accessors and prototypes behind plain properties", () => {
        const prototype = { inherited: 1 };
        for (let i = 0; i < iterations; ++i) {
            const object = {
                a: i,
                b: 1,
                method() {
                    return super.toString === Object.prototype.toString && this.a;
                },
                get a() {
                    return i + 1;
                },
                c: 2,
            };
            expect(Object.keys(object)).toEqual(["a", "b", "method", "c"]);
            expect(object.method()).toBe(i + 1);
            const child = { a: i, __proto__: prototype, b: 2 };
            expect(Object.getPrototypeOf(child)).toBe(prototype);
            expect(Object.keys(child)).toEqual(["a", "b"]);
            expect(child.a + child.b + child.inherited).toBe(i + 3);
        }
    });

    test("members that throw or suspend the function", () => {
        const thrower = {
            get p() {
                throw new RangeError("p");
            },
        };
        const make = (i, o) => ({ a: i, b: 1, ...o });
        function* suspended(o) {
            return { a: yield 1, b: 2, ...(yield 2), c: yield 3 };
        }
        for (let i = 0; i < iterations; ++i) {
            expect(() => make(i, thrower)).toThrowWithMessage(RangeError, "p");
            expect(make(i, { p: 1 })).toEqual({ a: i, b: 1, p: 1 });
            const generator = suspended();
            generator.next();
            generator.next(i);
            generator.next({ s: i });
            expect(generator.next(3).value).toEqual({ a: i, b: 2, s: i, c: 3 });
        }
    });

    test("spreads of any size behind plain properties", () => {
        for (let count = 0; count < 24; ++count) {
            const source = {};
            for (let i = 0; i < count; ++i) source["p" + i] = { i };
            // NB: Each count gets a function of its own, whose literal has shapes of its own.
            const make = new Function("i", "o", `return { first${count}: i, second: 1, ...o, last: i };`);
            for (let i = 0; i < 30; ++i) {
                const object = make(i, source);
                expect(Object.keys(object)).toEqual([`first${count}`, "second", ...Object.keys(source), "last"]);
                expect(Object.values(object)).toEqual([i, 1, ...Object.values(source), i]);
            }
        }
        const names = Array.from({ length: 80 }, (_, i) => "n" + i);
        const wide = new Function("i", "o", `return { ${names.map(name => name + ": i").join()}, ...o };`);
        for (let i = 0; i < 30; ++i) {
            const object = wide(i, { n3: "changed", last: 1 });
            expect(Object.keys(object)).toEqual([...names, "last"]);
            expect(object.n3).toBe("changed");
            expect(object.n79).toBe(i);
        }
    });

    test("literals whose shape changes between runs", () => {
        function make(i, spread) {
            return { a: i, ...spread, b: i };
        }
        for (let i = 0; i < iterations; ++i) {
            const object = make(i, i % 2 ? { c: 1 } : {});
            expect(object.a).toBe(i);
            expect(object.b).toBe(i);
            expect(object.c).toBe(i % 2 ? 1 : undefined);
        }
    });
});
