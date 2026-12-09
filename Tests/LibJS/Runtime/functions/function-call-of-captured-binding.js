// A function called by the name of a binding gets undefined as its this value, except inside `with`, where it gets the
// object that has the binding.
function strictThisAndArguments() {
    "use strict";
    return [this, ...arguments];
}

test("calling a captured binding before it is initialized", () => {
    function outer() {
        const call = () => late();
        expect(call).toThrowWithMessage(ReferenceError, "Binding late is not initialized");
        let late = () => 1;
        return call();
    }
    expect(outer()).toBe(1);
});

test("calls of captured bindings", () => {
    const callee = strictThisAndArguments;
    expect((() => callee(1))()).toEqual([undefined, 1]);
    expect((() => callee(...[1, 2]))()).toEqual([undefined, 1, 2]);
    expect((() => callee?.(1))()).toEqual([undefined, 1]);

    let missing;
    expect((() => missing?.())()).toBeUndefined();

    const [, strings, value] = (() => callee`a${1}b`)();
    expect(strings.raw).toEqual(["a", "b"]);
    expect(value).toBe(1);
    expect((() => callee`a`)()[0]).toBeUndefined();
});

test("calls inside with", () => {
    const callee = strictThisAndArguments;
    const object = { callee };
    with ({}) {
        expect(callee(1)).toEqual([undefined, 1]);
    }
    with (object) {
        expect(callee(1)).toEqual([object, 1]);
    }
});
