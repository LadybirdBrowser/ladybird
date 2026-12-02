// https://github.com/LadybirdBrowser/ladybird/issues/16807
function deepChain() {
    let object = {};
    for (let i = 0; i < 200_000; ++i) object = Object.create(object);
    return object;
}

test("[[HasProperty]] walks a very deep prototype chain", () => {
    const object = deepChain();
    expect(Reflect.has(object, "missing")).toBeFalse();
    expect("missing" in object).toBeFalse();
});

test("[[HasProperty]] walks a very deep prototype chain of arrays", () => {
    // Constructing each array with its prototype avoids the cycle check of setting a prototype later.
    function Prototyped() {}
    let array = [];
    for (let i = 0; i < 200_000; ++i) {
        Prototyped.prototype = array;
        array = Reflect.construct(Array, [], Prototyped);
    }
    expect(Reflect.has(array, "missing")).toBeFalse();
    expect("missing" in array).toBeFalse();
});

test("[[Set]] with another receiver on a very deep prototype chain does not crash", () => {
    const object = deepChain();
    const receiver = {};
    try {
        expect(Reflect.set(object, "missing", 1, receiver)).toBeTrue();
        expect(receiver.missing).toBe(1);
    } catch (error) {
        expect(error).toBeInstanceOf(InternalError);
    }
});
