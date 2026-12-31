// Instructions that read and write the same local, and throw in an inlined callee whose own handler then reads it.

const iterations = 2000;

function makeOperand() {
    const operand = {
        throws: false,
        valueOf() {
            if (operand.throws) throw new Error("no number");
            return 1;
        },
    };
    return operand;
}

function valueAfterThrow(...callees) {
    const callee = callees[0];
    const caller = new Function("callee", "operand", "return callee(operand);");
    for (const f of [caller, ...callees]) jit.prepare(f);
    const operand = makeOperand();
    for (let i = 0; i < iterations; ++i) caller(callee, operand);
    expect(jit.compile(caller)).toBe(jit.enabled);
    operand.throws = true;
    return caller(callee, operand) === operand;
}

test("the operand of an increment or decrement that throws keeps its value", () => {
    for (const update of ["value++", "value--", "++value", "--value"]) {
        const callee = new Function(
            "operand",
            `let value = operand; try { ${update}; } catch { return value; } return null;`
        );
        expect(valueAfterThrow(callee)).toBeTrue();
    }
});

test("the operand keeps its value where the result of the update is used", () => {
    for (const update of ["value++", "value--", "++value", "--value"]) {
        const callee = new Function(
            "operand",
            `let value = operand;
             let result = "unset";
             try { result = ${update}; } catch { return result === "unset" ? value : null; }
             return result;`
        );
        expect(valueAfterThrow(callee)).toBeTrue();
    }
});

test("the operand keeps its value in a function that is compiled on its own", () => {
    const update = new Function(
        "operand",
        "let value = operand; try { value++; } catch { return value; } return null;"
    );
    jit.prepare(update);
    const operand = makeOperand();
    for (let i = 0; i < iterations; ++i) update(operand);
    expect(jit.compile(update)).toBe(jit.enabled);
    operand.throws = true;
    expect(update(operand)).toBe(operand);
});

test("the operand keeps its value next to other live locals", () => {
    const callee = new Function(
        "operand",
        `let before = { name: "before" };
         let value = operand;
         let after = [1, 2];
         try { value++; } catch { return before.name === "before" && after.length === 2 ? value : null; }
         return null;`
    );
    expect(valueAfterThrow(callee)).toBeTrue();
});

test("the operand keeps its value in a callee inlined two calls deep", () => {
    const inner = new Function("operand", "let value = operand; try { value++; } catch { return value; } return null;");
    const outer = new Function("inner", "return function (operand) { return inner(operand); };")(inner);
    expect(valueAfterThrow(outer, inner)).toBeTrue();
});

test("a handler further out sees its own locals", () => {
    const inner = new Function("operand", "let value = operand; value++; return value;");
    const outer = new Function(
        "inner",
        "return function (operand) { let kept = operand; try { inner(operand); } catch { return kept; } return null; };"
    )(inner);
    expect(valueAfterThrow(outer, inner)).toBeTrue();
});

test("an iterator that throws leaves the values an inlined callee destructured before", () => {
    let throws = false;
    const iterable = {
        [Symbol.iterator]() {
            let step = 0;
            return {
                next() {
                    if (++step === 2 && throws) throw new Error("no next");
                    return { value: step, done: false };
                },
                return() {
                    return {};
                },
            };
        },
    };
    const callee = iterable => {
        let first = 0;
        let second = 0;
        try {
            [first, second] = iterable;
        } catch {
            return `caught ${first} ${second}`;
        }
        return `${first} ${second}`;
    };
    const caller = new Function("callee", "iterable", "return callee(iterable);");
    for (const f of [caller, callee]) jit.prepare(f);
    for (let i = 0; i < iterations; ++i) expect(caller(callee, iterable)).toBe("1 2");
    expect(jit.compile(caller)).toBe(jit.enabled);
    throws = true;
    expect(caller(callee, iterable)).toBe("caught 1 0");
});
