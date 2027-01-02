// Functions whose captured bindings only need an environment on some paths. Each runs often enough to get compiled.
const ITERATIONS = 3000;

function repeat(callback) {
    for (let i = 0; i < ITERATIONS; ++i) callback(i);
}

test("returning before the closure", () => {
    function f(value, early) {
        let doubled = value * 2;
        if (early) return doubled;
        return () => doubled + value;
    }
    repeat(i => {
        expect(f(i, true)).toBe(i * 2);
        if (i % 100 === 0) expect(f(i, false)()).toBe(i * 3);
    });
});

test("assignments before and after the closure is created", () => {
    function f(value, makeClosure) {
        var count = value;
        count++;
        let closure = null;
        if (makeClosure) {
            closure = () => ++count;
            count += 10;
            closure();
        }
        count += 100;
        return [count, closure];
    }
    repeat(i => {
        expect(f(i, false)[0]).toBe(i + 101);
        const [count, closure] = f(i, true);
        expect(count).toBe(i + 112);
        expect(closure()).toBe(i + 113);
    });
});

test("closures in a loop share the bindings of the function", () => {
    function f(count) {
        var total = 0;
        if (count === 0) return total;
        const closures = [];
        for (var i = 0; i < count; ++i) closures.push(() => (total += i));
        for (const closure of closures) closure();
        return total;
    }
    repeat(i => {
        expect(f(0)).toBe(0);
        if (i % 50 === 0) expect(f(3)).toBe(9);
    });
});

test("outer bindings are found with and without the environment", () => {
    let outer = 1;
    function f(value, makeClosure) {
        outer += value;
        let result = outer;
        if (makeClosure) {
            const closure = () => value + outer;
            result = closure();
        }
        outer -= value;
        return result + outer;
    }
    repeat(i => {
        expect(f(2, i % 3 === 0)).toBe(i % 3 === 0 ? 6 : 4);
        expect(outer).toBe(1);
    });
});

test("this, new.target, super and arguments of arrow functions", () => {
    function sloppy(early) {
        if (early) return typeof this;
        return (() => [typeof this, new.target])();
    }
    expect(sloppy.call(5, true)).toBe("object");
    expect(sloppy.call(5, false)[0]).toBe("object");
    expect(sloppy.call(undefined, true)).toBe("object");

    function strict(early) {
        "use strict";
        if (early) return this;
        return (() => this)();
    }
    class Base {
        name() {
            return "base";
        }
    }
    class Derived extends Base {
        constructor() {
            super();
            this.value = 7;
        }
        name(early) {
            if (early) return super.name() + this.value;
            return (() => super.name() + this.value)();
        }
    }
    function Construct(early) {
        this.early = early;
        if (early) return;
        this.target = (() => new.target)();
    }
    const derived = new Derived();
    repeat(i => {
        const early = i % 4 !== 0;
        expect(strict.call(i, early)).toBe(i);
        expect(derived.name(early)).toBe("base7");
        const constructed = new Construct(early);
        expect(constructed.early).toBe(early);
        expect(constructed.target).toBe(early ? undefined : Construct);
    });
});

test("parameters with default values", () => {
    function f(elementType, mode = "default", index) {
        const active = mode === "active";
        const key = elementType + "-" + mode;
        if (!active) return key + index;
        return (() => [key, mode, index, active].join())();
    }
    function sameName(value = 1, early) {
        var value;
        if (early) return value;
        value++;
        return (() => value)();
    }
    function closureInParameter(a, b = () => a) {
        var a;
        if (a === 1) return b();
        a = 5;
        return [a, b(), (() => a)()].join();
    }
    repeat(i => {
        expect(f("bar", undefined, i)).toBe("bar-default" + i);
        expect(f("bar", "active", i)).toBe("bar-active,active," + i + ",true");
        expect(sameName(undefined, true)).toBe(1);
        expect(sameName(undefined, false)).toBe(2);
        expect(closureInParameter(1)).toBe(1);
        expect(closureInParameter(2)).toBe("5,2,5");
    });
});

test("dead zone of captured bindings", () => {
    function readsEarly(early) {
        if (early) return late;
        let late = 1;
        return () => late;
    }
    function closureReadsEarly(early) {
        if (early) return 0;
        const closure = () => late;
        if (early === undefined) closure();
        let late = 3;
        return closure();
    }
    function assignsConstant(early) {
        const constant = 1;
        if (early) return constant;
        constant = 2;
        return () => constant;
    }
    repeat(() => {
        expect(closureReadsEarly(true)).toBe(0);
        expect(closureReadsEarly(false)).toBe(3);
        expect(assignsConstant(true)).toBe(1);
    });
    expect(() => readsEarly(true)).toThrowWithMessage(ReferenceError, "late");
    expect(() => closureReadsEarly()).toThrowWithMessage(ReferenceError, "late");
    expect(() => assignsConstant(false)).toThrow(TypeError);
});

test("exception handlers", () => {
    function thrower(shouldThrow) {
        if (shouldThrow) throw 1;
    }
    function f(value, mode) {
        let state = value;
        if (mode === 0) return state;
        try {
            state++;
            thrower(mode === 1);
            const closure = () => ++state;
            closure();
            thrower(mode === 2);
        } catch {
            state += 10;
            return state;
        } finally {
            state += 100;
        }
        return state;
    }
    function scopes(value, mode) {
        let state = value;
        if (mode === 0) return state;
        try {
            let inner = state;
            const closure = () => inner + state;
            thrower(mode === 1);
            state = closure();
        } catch (error) {
            return [state, (() => error + state)()].join();
        }
        return state;
    }
    repeat(i => {
        expect(f(i, 0)).toBe(i);
        expect(f(i, 1)).toBe(i + 11);
        expect(f(i, 2)).toBe(i + 12);
        expect(f(i, 3)).toBe(i + 102);
        expect(scopes(i, 0)).toBe(i);
        expect(scopes(i, 1)).toBe(i + "," + (i + 1));
        expect(scopes(i, 2)).toBe(i * 2);
    });
});

test("closures inside scopes with their own bindings", () => {
    function f(list, early) {
        let total = 0;
        if (early) return total;
        const closures = [];
        for (const item of list) {
            let doubled = item * 2;
            closures.push(() => (total += doubled + item));
        }
        switch (list.length) {
            case 2:
                let two = 2;
                closures.push(() => (total += two));
        }
        closures.forEach(closure => closure());
        return total;
    }
    repeat(i => {
        expect(f([1, 2], true)).toBe(0);
        if (i % 20 === 0) {
            expect(f([1, 2], false)).toBe(11);
            expect(f([1, 2, 3], false)).toBe(18);
        }
    });
});

test("a closure that is created for the first time in inlined code", () => {
    let calls = 0;
    function callee(value, makeClosure) {
        const offset = value + 1;
        if (makeClosure) return (() => ((calls += 1), offset + value))();
        return offset;
    }
    function caller(value, makeClosure) {
        return callee(value, makeClosure) + callee(value + 1, false);
    }
    repeat(i => {
        expect(caller(i, false)).toBe(2 * i + 3);
    });
    repeat(i => {
        expect(caller(i, true)).toBe(3 * i + 3);
    });
    expect(calls).toBe(ITERATIONS);
});

test("eval and arguments still see the bindings", () => {
    function evaluates(value, early) {
        if (early) return eval("value");
        return (() => value)();
    }
    function mapped(value, early) {
        arguments[0] = value + 1;
        if (early) return value;
        return (() => value + arguments[0])();
    }
    repeat(i => {
        expect(evaluates(i, i % 2 === 0)).toBe(i);
        expect(mapped(i, true)).toBe(i + 1);
        expect(mapped(i, false)).toBe(2 * i + 2);
    });
});

test("more slots than operands can name", () => {
    const names = Array.from({ length: 300 }, (_, i) => `local${i}`);
    const makeFunction = new Function(
        "outer",
        `return function (value, early) {
            ${names.map((name, i) => `let ${name} = value + ${i};`).join("\n")}
            if (early) return local299 + outer;
            const closure = () => value++;
            closure();
            ${names.map(name => `${name} += value;`).join("\n")}
            return [value, outer, ${names.join(" + ")}].join();
        };`
    );
    const f = makeFunction(1000);
    repeat(i => {
        expect(f(i, true)).toBe(i + 1299);
        expect(f(i, false)).toBe([i + 1, 1000, 300 * (2 * i + 1) + 44850].join());
    });
});

test("more bindings than compiled code can create an environment for", () => {
    const names = Array.from({ length: 20 }, (_, i) => `captured${i}`);
    const makeFunction = new Function(
        "outer",
        `return function (value, early) {
            ${names.map((name, i) => `let ${name} = value + ${i};`).join("\n")}
            if (early) return captured0 + outer;
            const sum = () => ${names.join(" + ")};
            captured3++;
            return sum() + outer;
        };`
    );
    const f = makeFunction(1000);
    repeat(i => {
        expect(f(i, true)).toBe(i + 1000);
        expect(f(i, false)).toBe(20 * i + 1191);
    });
});

test("closures right after a loop or a switch that ends in a break", () => {
    function afterLoop(early) {
        let x = 1;
        if (early) return x;
        while (true) {
            break;
        }
        return () => x;
    }
    function afterSwitch(early, kind) {
        let x = 1;
        if (early) return x;
        switch (kind) {
            case 1:
                x = 2;
                break;
        }
        return () => x;
    }
    expect(afterLoop(true)).toBe(1);
    expect(afterLoop(false)()).toBe(1);
    expect(afterSwitch(true)).toBe(1);
    expect(afterSwitch(false, 1)()).toBe(2);
    expect(afterSwitch(false, 2)()).toBe(1);
});

test("environments with a this value in compiled code", () => {
    class Base {
        inherited(value) {
            return value + 1;
        }
    }
    class Derived extends Base {
        constructor() {
            super();
            this.own = 10;
        }
        usesThis(value, early) {
            let doubled = value * 2;
            if (early) return doubled;
            return () => [this.own, doubled++, new.target, super.inherited(value)];
        }
        withoutBindings(early) {
            if (early) return this;
            return () => this;
        }
    }
    function Constructor(early) {
        this.own = 5;
        if (early) return;
        this.closure = () => [this.own, new.target];
    }
    function sloppy(early) {
        if (early) return typeof this;
        return () => typeof this;
    }
    function strict(early) {
        "use strict";
        if (early) return this;
        return () => this;
    }
    const object = new Derived();
    const closures = [];
    repeat(i => {
        expect(object.usesThis(i, true)).toBe(2 * i);
        const closure = object.usesThis(i, false);
        expect(closure()).toEqual([10, 2 * i, undefined, i + 1]);
        expect(closure()).toEqual([10, 2 * i + 1, undefined, i + 1]);
        closures.push(closure);

        expect(object.withoutBindings(false)()).toBe(object);
        expect(new Constructor(true).closure).toBeUndefined();
        const constructed = new Constructor(false);
        expect(constructed.closure()).toEqual([5, Constructor]);
        expect(Reflect.construct(Constructor, [false], Derived).closure()).toEqual([5, Derived]);
        Constructor.call(constructed, false);
        expect(constructed.closure()).toEqual([5, undefined]);

        expect(sloppy.call(i, false)()).toBe("object");
        expect(strict.call(i, false)()).toBe(i);
        expect(strict.call("text", false)()).toBe("text");
        expect(strict(false)()).toBeUndefined();
    });
    gc();
    closures.forEach((closure, i) => expect(closure()).toEqual([10, 2 * i + 2, undefined, i + 1]));
});
