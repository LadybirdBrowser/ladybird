test("inside parenthesis", () => {
    expect((1, 2, 3)).toBe(3);
    expect((1, 2 + 3, 4)).toBe(4);
});

test("with post-increment operator", () => {
    let foo = 0;
    foo = (foo++, foo);
    expect(foo).toBe(1);
});

test("discarded values leave pending operands intact", () => {
    function sum(x, overwrite) {
        return x + (x++, overwrite ? ((x = 20), x + 1) : x);
    }
    expect(sum(3, true)).toBe(24);
    expect(sum(3, false)).toBe(7);
});

test("a comma expression returns a value even when its last operand is a reference", () => {
    const object = {
        receiver() {
            "use strict";
            return this;
        },
    };
    expect((0, object.receiver)()).toBeUndefined();
    const localToCommaExpression = 1;
    expect((0, eval)("typeof localToCommaExpression")).toBe("undefined");
});

test("a discarded operand can throw before the next operand runs", () => {
    let reached = false;
    expect(() => (null.property, (reached = true))).toThrow(TypeError);
    expect(reached).toBeFalse();
});

test("commas in a for loop and in an arrow parameter default", () => {
    let first = 0;
    let second = 0;
    const read = (a, b = (first++, first)) => a + b;
    for (first++, second++; first < 4; first++, second++) {
        const expected = first + second + 1;
        expect(read(second)).toBe(expected);
    }
    expect(first).toBe(5);
    expect(second).toBe(3);
});

test("with assignment operator", () => {
    var a, b, c;
    expect(((a = b = 3), (c = 4))).toBe(4);
    expect(a).toBe(3);
    expect(b).toBe(3);
    expect(c).toBe(4);

    var x, y, z;
    expect((x = ((y = 5), (z = 6)))).toBe(6);
    expect(x).toBe(6);
    expect(y).toBe(5);
    expect(z).toBe(6);
});
