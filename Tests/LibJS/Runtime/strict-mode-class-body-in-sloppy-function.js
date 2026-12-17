function assignsInComputedKey() {
    class C {
        [(undeclaredInComputedKey = "a")]() {}
    }
}

function assignsInHeritage() {
    class C extends (undeclaredInHeritage = Object) {}
}

function assignsAfterClass() {
    class C {
        m() {}
    }
    undeclaredAfterClass = 1;
    return undeclaredAfterClass;
}

function deletesBeforeAndAfterClass() {
    const object = Object.freeze({ a: 1 });
    const before = delete object.a;
    class C {}
    const after = delete object.a;
    return [before, after];
}

// The body has an environment of its own here, so its code is generated apart from that of the parameters.
function assignsInComputedKeyAfterParameters(a = () => 1) {
    var a;
    const getA = () => a;
    class C {
        [(undeclaredAfterParameters = "a")]() {}
    }
}

function assignsBeforeClassAfterParameters(a = () => 1) {
    var a;
    const getA = () => a;
    undeclaredBeforeClass = 1;
    class C {}
    return undeclaredBeforeClass;
}

test("assignments in a class heritage or computed key are strict", () => {
    for (let i = 0; i < 3; ++i) {
        expect(assignsInComputedKey).toThrowWithMessage(ReferenceError, "'undeclaredInComputedKey' is not defined");
        expect(assignsInHeritage).toThrowWithMessage(ReferenceError, "'undeclaredInHeritage' is not defined");
    }
});

test("code around a class in a sloppy function stays sloppy", () => {
    for (let i = 0; i < 3; ++i) {
        expect(assignsAfterClass()).toBe(1);
        expect(deletesBeforeAndAfterClass()).toEqual([false, false]);
    }
});

test("only the class is strict in a body apart from its parameters", () => {
    for (let i = 0; i < 3; ++i) {
        expect(assignsInComputedKeyAfterParameters).toThrowWithMessage(
            ReferenceError,
            "'undeclaredAfterParameters' is not defined"
        );
        expect(assignsBeforeClassAfterParameters()).toBe(1);
    }
});
