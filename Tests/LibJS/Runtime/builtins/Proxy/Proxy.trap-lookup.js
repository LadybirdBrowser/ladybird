// A proxy looks its trap up on the handler for each operation, like any other property read.

const traps = {
    getPrototypeOf: proxy => Object.getPrototypeOf(proxy),
    setPrototypeOf: proxy => Object.setPrototypeOf(proxy, null),
    isExtensible: proxy => Object.isExtensible(proxy),
    preventExtensions: proxy => Object.preventExtensions(proxy),
    getOwnPropertyDescriptor: proxy => Object.getOwnPropertyDescriptor(proxy, "foo"),
    defineProperty: proxy => Object.defineProperty(proxy, "foo", { value: 1, configurable: true }),
    has: proxy => "foo" in proxy,
    get: proxy => proxy.foo,
    set: proxy => (proxy.foo = 1),
    deleteProperty: proxy => delete proxy.foo,
    ownKeys: proxy => Reflect.ownKeys(proxy),
    apply: proxy => proxy(),
    construct: proxy => new proxy(),
};

class Trapped extends Error {}

function throwingTrap() {
    throw new Trapped();
}

function newTarget() {
    return function () {};
}

for (const [trapName, operation] of Object.entries(traps)) {
    describe(`the "${trapName}" trap`, () => {
        test("is found when it is added to the handler", () => {
            const handler = {};
            const proxy = new Proxy(newTarget(), handler);
            for (let i = 0; i < 3; ++i) operation(new Proxy(newTarget(), handler));
            handler[trapName] = throwingTrap;
            expect(() => operation(proxy)).toThrow(Trapped);
        });

        test("is gone when it is deleted from the handler", () => {
            const handler = { [trapName]: throwingTrap };
            const proxy = new Proxy(newTarget(), handler);
            for (let i = 0; i < 3; ++i) expect(() => operation(proxy)).toThrow(Trapped);
            delete handler[trapName];
            operation(proxy);
        });

        test("is the function the handler holds now", () => {
            let calls = 0;
            const handler = { [trapName]: throwingTrap };
            const proxy = new Proxy(newTarget(), handler);
            for (let i = 0; i < 3; ++i) expect(() => operation(proxy)).toThrow(Trapped);
            handler[trapName] = function () {
                ++calls;
                throw new Trapped();
            };
            expect(() => operation(proxy)).toThrow(Trapped);
            expect(calls).toBe(1);
        });

        test("is skipped when undefined or null", () => {
            operation(new Proxy(newTarget(), { [trapName]: undefined }));
            operation(new Proxy(newTarget(), { [trapName]: null }));
        });

        test("must be callable", () => {
            const handler = { [trapName]: throwingTrap };
            const proxy = new Proxy(newTarget(), handler);
            for (let i = 0; i < 3; ++i) expect(() => operation(proxy)).toThrow(Trapped);
            handler[trapName] = 1;
            expect(() => operation(proxy)).toThrow(TypeError);
        });

        test("is found on the prototype of the handler", () => {
            const prototype = {};
            const handler = Object.create(prototype);
            const proxy = new Proxy(newTarget(), handler);
            for (let i = 0; i < 3; ++i) operation(new Proxy(newTarget(), handler));
            prototype[trapName] = throwingTrap;
            expect(() => operation(proxy)).toThrow(Trapped);
            handler[trapName] = undefined;
            operation(new Proxy(newTarget(), handler));
        });

        test("is found after the handler gets another prototype", () => {
            const handler = {};
            const proxy = new Proxy(newTarget(), handler);
            for (let i = 0; i < 3; ++i) operation(new Proxy(newTarget(), handler));
            Object.setPrototypeOf(handler, { [trapName]: throwingTrap });
            expect(() => operation(proxy)).toThrow(Trapped);
        });

        test("is read through a getter on each operation", () => {
            let reads = 0;
            const handler = {
                get [trapName]() {
                    ++reads;
                    return undefined;
                },
            };
            for (let i = 0; i < 3; ++i) operation(new Proxy(newTarget(), handler));
            expect(reads).toBe(3);
        });

        test("is read through a handler that is a proxy", () => {
            const names = [];
            const handler = new Proxy(
                {},
                {
                    get(target, name) {
                        names.push(name);
                        return undefined;
                    },
                }
            );
            for (let i = 0; i < 3; ++i) operation(new Proxy(newTarget(), handler));
            expect(names.filter(name => name === trapName)).toHaveLength(3);
        });

        test("is found on each of many handlers", () => {
            const handlers = [];
            for (let i = 0; i < 20; ++i) handlers.push({ ["filler" + i]: 1, [trapName]: throwingTrap });
            for (let round = 0; round < 2; ++round) {
                for (const handler of handlers)
                    expect(() => operation(new Proxy(newTarget(), handler))).toThrow(Trapped);
            }
            for (const handler of handlers) {
                delete handler[trapName];
                operation(new Proxy(newTarget(), handler));
            }
        });
    });
}
