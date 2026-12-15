test("captured bindings are initialized individually in declaration order", () => {
    function create(a = 1, b = a) {
        let [x = b, y = x] = [];
        const read = () => [a, b, x, y];
        x = y + 1;
        return [x, read()];
    }
    expect(create()).toEqual([2, [1, 1, 2, 1]]);

    function laterParameter(a = b, b = 1) {
        return () => b;
    }
    function laterBinding() {
        let [a = b, b = 1] = [];
        return () => b;
    }
    expect(laterParameter).toThrow(ReferenceError);
    expect(laterBinding).toThrow(ReferenceError);
});

test("direct entry into a switch case skips earlier captured declarations", () => {
    function run(n) {
        let x = 42;
        switch (n) {
            case 0:
                let x = 1;
                return [x, () => x];
            case 1:
                return typeof x;
            case 2:
                x = 2;
        }
        return () => x;
    }
    expect(run(0)[1]()).toBe(1);
    expect(() => run(1)).toThrow(ReferenceError);
    expect(() => run(2)).toThrow(ReferenceError);
    expect(run(3)()).toBe(42);
});

test("closure creation precedes initialization of later bindings", () => {
    function beforeDeclaration() {
        const read = () => x;
        read();
        let x = 1;
    }
    function hoisted() {
        read();
        let x = 1;
        function read() {
            return x;
        }
    }
    function parameter(read = () => b, b = read()) {}
    function pattern([read = () => b, b = read()] = []) {}
    function laterCase(n) {
        switch (n) {
            case 0:
                let x = 1;
            case 1:
                return () => x;
        }
    }

    expect(beforeDeclaration).toThrow(ReferenceError);
    expect(hoisted).toThrow(ReferenceError);
    expect(parameter).toThrow(ReferenceError);
    expect(pattern).toThrow(ReferenceError);
    expect(laterCase(0)()).toBe(1);
    expect(laterCase(1)).toThrow(ReferenceError);
});

test("nested closures share initialized bindings across calls", () => {
    function make(value = 1, initial = () => value) {
        let count = initial();
        const increment = () => ++count;
        return () => [increment(), count, initial()];
    }
    const next = make();
    expect(next()).toEqual([2, 2, 1]);
    expect(next()).toEqual([3, 3, 1]);
});
