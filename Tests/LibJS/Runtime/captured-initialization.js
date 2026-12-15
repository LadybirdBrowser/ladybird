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
