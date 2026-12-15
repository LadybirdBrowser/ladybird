test("var in for head", () => {
    for (var v = 5; false; );
    expect(v).toBe(5);
});

test("let in for head", () => {
    for (let l = 5; false; );
    expect(() => {
        l;
    }).toThrowWithMessage(ReferenceError, "'l' is not defined");
});

test("const in for head", () => {
    for (const c = 5; false; );
    expect(() => {
        c;
    }).toThrowWithMessage(ReferenceError, "'c' is not defined");
});

test("let variables captured by value", () => {
    let result = "";
    let functionList = [];
    for (let i = 0; i < 9; i++) {
        result += i;
        functionList.push(function () {
            return i;
        });
    }
    for (let i = 0; i < functionList.length; i++) {
        result += functionList[i]();
    }

    expect(result).toEqual("012345678012345678");
});

test("let variables captured by value when the body continues", () => {
    const functions = [];
    for (let i = 0; i < 3; i++) {
        functions.push(() => i);
        continue;
    }
    expect(functions.map(f => f())).toEqual([0, 1, 2]);

    functions.length = 0;
    for (let i = 0; i < 4; i++) {
        functions.push(() => i);
        if (i % 2 === 0) continue;
    }
    expect(functions.map(f => f())).toEqual([0, 1, 2, 3]);

    functions.length = 0;
    outer: for (let i = 0; i < 3; i++) {
        for (;;) {
            functions.push(() => i);
            continue outer;
        }
    }
    expect(functions.map(f => f())).toEqual([0, 1, 2]);
});

test("the first iteration is separate from closures created in the initializer", () => {
    let before, first;
    for (let i = ((before = () => i), 0); i < 1; ++i) {
        first = () => i;
        i = 7;
    }
    expect(before()).toBe(0);
    expect(first()).toBe(7);

    for (let i = 0, read = () => i; i < 1; ++i) {
        i = 2;
        expect(read()).toBe(0);
    }

    for (let i = ((before = eval("() => i")), 0); i < 1; ++i) {
        i = 7;
    }
    expect(before()).toBe(0);
});

test("captured loop bindings shadow the outer name while evaluating the RHS", () => {
    function iterate(x) {
        for (const x of x) return () => x;
    }
    function enumerate(x) {
        for (let x in x) return () => x;
    }
    expect(() => iterate([1])).toThrow(ReferenceError);
    expect(() => enumerate({ a: 1 })).toThrow(ReferenceError);

    let read;
    for (const x of [(read = () => x)]) {
        expect(x).toBe(read);
    }
    expect(read).toThrow(ReferenceError);
    for (let x in ((read = eval("() => x")), { a: 1 })) {
        expect(x).toBe("a");
    }
    expect(read).toThrow(ReferenceError);
});

test("loop bindings captured in the body are fresh when the RHS is a local", () => {
    function capture(array) {
        const object = { a: 1, b: 2 };
        const readers = [];
        for (const x of array) readers.push(() => x);
        for (let key in object) readers.push(() => key);
        return readers.map(read => read());
    }
    expect(capture([1, 2])).toEqual([1, 2, "a", "b"]);
});

test("property reads in loop heads preserve shadowing and getter effects", () => {
    let calls = 0;
    const source = {
        get items() {
            ++calls;
            return [1, 2];
        },
        read() {
            const readers = [];
            for (const item of this.items) readers.push(() => item);
            return readers.map(read => read());
        },
    };
    expect(source.read()).toEqual([1, 2]);
    expect(calls).toBe(1);
    expect(() => {
        for (const source of source.items) void (() => source);
    }).toThrow(ReferenceError);
    expect(calls).toBe(1);
});
