test("a function that inlines a chain of calls tiers up near the native stack limit", () => {
    function f5(x) {
        return x + 1;
    }
    function f4(x) {
        return f5(x) + 1;
    }
    function f3(x) {
        return f4(x) + 1;
    }
    function f2(x) {
        return f3(x) + 1;
    }
    function f1(x) {
        return f2(x) + 1;
    }
    function f0(x) {
        return f1(x) + 1;
    }

    const results = new Set();
    function recurse() {
        try {
            Reflect.apply(recurse, null, []);
        } catch {}
        try {
            results.add(f0(0));
        } catch {}
    }
    for (let i = 0; i < 3; ++i) recurse();
    expect([...results]).toEqual([6]);
});
