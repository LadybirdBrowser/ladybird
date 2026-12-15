// https://github.com/LadybirdBrowser/ladybird/issues/3584
test("converting an object with a very deep ordinary prototype chain to a primitive", () => {
    let object = {};
    for (let i = 0; i < 200_000; ++i) object = Object.create(object);
    expect(Number(object)).toBeNaN();
});

// A proxy in the prototype chain still calls [[Get]] recursively. The stack check must
// report a catchable error before the native stack overflows.
function convertsToNumber(object) {
    try {
        Number(object);
        return true;
    } catch {
        return false;
    }
}

test("converting an object with a very deep chain of proxy prototypes does not crash", () => {
    // Object.create() sets the prototype at creation without a cycle check — so the chain is built in linear time.
    let object = {};
    for (let depth = 0; depth < 1_000_000 && convertsToNumber(object); depth += 10_000) {
        for (let i = 0; i < 10_000; ++i) object = Object.create(new Proxy(object, {}));
    }

    expect(() => {
        Number(object);
    }).toThrowWithMessage(InternalError, "Call stack size limit exceeded");
});
