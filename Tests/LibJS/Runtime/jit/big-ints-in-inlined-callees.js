// JIT code applies operators to two BigInts in inlined callees without the frames of the inlined calls. Everything else
// the operators do, like throwing and converting objects, happens in those frames.

const iterations = 200;

const operators = {
    add: (a, b) => a + b,
    sub: (a, b) => a - b,
    mul: (a, b) => a * b,
    div: (a, b) => a / b,
    mod: (a, b) => a % b,
    and: (a, b) => a & b,
    or: (a, b) => a | b,
    xor: (a, b) => a ^ b,
    leftShift: (a, b) => a << b,
    rightShift: (a, b) => a >> b,
    lessThan: (a, b) => a < b,
    lessThanEquals: (a, b) => a <= b,
    greaterThan: (a, b) => a > b,
    greaterThanEquals: (a, b) => a >= b,
    jumpLessThan: (a, b) => (a < b ? "yes" : "no"),
    jumpLessThanEquals: (a, b) => (a <= b ? "yes" : "no"),
    jumpGreaterThan: (a, b) => (a > b ? "yes" : "no"),
    jumpGreaterThanEquals: (a, b) => (a >= b ? "yes" : "no"),
};

// NB: Each operator gets a caller of its own, which then inlines it.
function callerOf(operator) {
    return new Function("operator", "return (a, b) => operator(a, b);")(operator);
}

describe("operators on BigInts in inlined callees", () => {
    const expected = {
        add: [-4n, 10n],
        sub: [-10n, 4n],
        mul: [-21n, 21n],
        div: [-2n, 2n],
        mod: [-1n, 1n],
        and: [1n, 3n],
        or: [-5n, 7n],
        xor: [-6n, 4n],
        leftShift: [-56n, 56n],
        rightShift: [-1n, 0n],
        lessThan: [true, false],
        lessThanEquals: [true, false],
        greaterThan: [false, true],
        greaterThanEquals: [false, true],
        jumpLessThan: ["yes", "no"],
        jumpLessThanEquals: ["yes", "no"],
        jumpGreaterThan: ["no", "yes"],
        jumpGreaterThanEquals: ["no", "yes"],
    };

    for (const [name, operator] of Object.entries(operators)) {
        test(name, () => {
            const call = callerOf(operator);
            for (let i = 0; i < iterations; ++i) {
                expect(call(-7n, 3n)).toBe(expected[name][0]);
                expect(call(7n, 3n)).toBe(expected[name][1]);
            }
        });
    }

    test("equal operands", () => {
        const less = callerOf(operators.jumpLessThan);
        const lessOrEqual = callerOf(operators.jumpLessThanEquals);
        for (let i = 0; i < iterations; ++i) {
            expect(less(5n, 5n)).toBe("no");
            expect(lessOrEqual(5n, 5n)).toBe("yes");
        }
    });

    test("conditions of loops", () => {
        const loops = {
            lessThan(value, limit) {
                do value += 1n;
                while (value < limit);
                return value;
            },
            lessThanEquals(value, limit) {
                do value += 1n;
                while (value <= limit);
                return value;
            },
            greaterThan(value, limit) {
                do value -= 1n;
                while (value > limit);
                return value;
            },
            greaterThanEquals(value, limit) {
                do value -= 1n;
                while (value >= limit);
                return value;
            },
        };
        const expected = { lessThan: 5n, lessThanEquals: 6n, greaterThan: -5n, greaterThanEquals: -6n };
        for (const [name, loop] of Object.entries(loops)) {
            const call = callerOf(loop);
            const limit = name.startsWith("less") ? 5n : -5n;
            for (let i = 0; i < iterations; ++i) expect(call(0n, limit)).toBe(expected[name]);
        }
    });

    test("shifting right by a negative count", () => {
        const call = callerOf(operators.rightShift);
        for (let i = 0; i < iterations; ++i) {
            expect(call(3n, 1n)).toBe(1n);
            expect(call(3n, -4n)).toBe(48n);
        }
    });

    test("dividing by zero throws from the inlined callee", () => {
        function divide(a, b) {
            "use strict";
            return a / b;
        }
        function remainder(a, b) {
            "use strict";
            return a % b;
        }
        function run(a, b) {
            "use strict";
            let result = 0n;
            try {
                result = divide(a, b);
                result += remainder(a, b);
            } catch (error) {
                return [result, error];
            }
            return result;
        }
        for (let i = 0; i < iterations; ++i) expect(run(7n, 2n)).toBe(4n);
        for (let i = 0; i < iterations; ++i) {
            const [result, error] = run(7n, 0n);
            expect(result).toBe(0n);
            expect(error).toBeInstanceOf(RangeError);
            expect(error.stack.includes("divide")).toBeTrue();
            expect(() => remainder(7n, 0n)).toThrow(RangeError);
        }
    });

    test("other operands after BigInts", () => {
        const call = callerOf(operators.add);
        for (let i = 0; i < iterations; ++i) expect(call(1n, 2n)).toBe(3n);
        for (let i = 0; i < iterations; ++i) {
            expect(call(1, 2)).toBe(3);
            expect(call("a", 2n)).toBe("a2");
            expect(call({ valueOf: () => 4n }, 2n)).toBe(6n);
            expect(() => call(1n, 2)).toThrow(TypeError);
        }
    });

    test("values that are live across the operator", () => {
        function scale(value, factor) {
            return value * factor;
        }
        function run(a, b, c, d, number) {
            const double = number + 0.5;
            const first = scale(a, b);
            const second = scale(c, d);
            return `${a} ${b} ${c} ${d} ${double} ${number} ${first} ${second}`;
        }
        for (let i = 0; i < iterations; ++i) expect(run(2n, 3n, 5n, 7n, i)).toBe(`2 3 5 7 ${i + 0.5} ${i} 6 35`);
    });

    test("methods of objects that are never allocated", () => {
        class Pair {
            constructor(first, second) {
                this.first = first;
                this.second = second;
            }
            times(other) {
                return new Pair(
                    (this.first * other.first - this.second * other.second) % 1000003n,
                    (this.first * other.second + this.second * other.first) % 1000003n
                );
            }
        }
        function run(a, b) {
            return new Pair(a, b).times(new Pair(b, a)).times(new Pair(a, a)).second;
        }
        for (let i = 0; i < iterations; ++i) {
            expect(run(3n, 5n)).toBe(102n);
            if (i % 50 === 0) gc();
        }
    });
});
