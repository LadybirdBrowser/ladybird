// https://github.com/LadybirdBrowser/ladybird/issues/20679
describe("internal methods of deeply nested proxies near the stack limit throw a catchable error", () => {
    function nestedProxy(target) {
        for (let i = 0; i < 9000; ++i) target = new Proxy(target, {});
        return target;
    }

    function runAtManyDepths(operation) {
        let depth = 0;
        function recurse() {
            const level = depth++;
            try {
                [0].forEach(recurse);
            } catch (e) {}
            if (level % 500 !== 0) return;
            try {
                operation();
            } catch (e) {}
        }
        expect(recurse).not.toThrow();
    }

    const object = nestedProxy({});
    const callable = nestedProxy(function () {});

    test("[[GetPrototypeOf]]", () => runAtManyDepths(() => Object.getPrototypeOf(object)));
    test("[[SetPrototypeOf]]", () => runAtManyDepths(() => Reflect.setPrototypeOf(object, null)));
    test("[[IsExtensible]]", () => runAtManyDepths(() => Object.isExtensible(object)));
    test("[[GetOwnProperty]]", () => runAtManyDepths(() => Object.getOwnPropertyDescriptor(object, "a")));
    test("[[DefineOwnProperty]]", () =>
        runAtManyDepths(() => Object.defineProperty(object, "a", { value: 1, configurable: true })));
    test("[[HasProperty]]", () => runAtManyDepths(() => "a" in object));
    test("[[Get]]", () => runAtManyDepths(() => object.a));
    test("[[Set]]", () =>
        runAtManyDepths(() => {
            object.a = 1;
        }));
    test("[[Delete]]", () => runAtManyDepths(() => delete object.a));
    test("[[OwnPropertyKeys]]", () => runAtManyDepths(() => Reflect.ownKeys(object)));
    test("[[Call]]", () => runAtManyDepths(() => callable()));
    test("[[Construct]]", () => runAtManyDepths(() => new callable()));
});
