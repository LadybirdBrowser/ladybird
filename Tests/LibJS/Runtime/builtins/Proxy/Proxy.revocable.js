test("length is 2", () => {
    expect(Proxy.revocable).toHaveLength(2);
});

describe("errors", () => {
    test("constructor argument count", () => {
        expect(() => {
            Proxy.revocable();
        }).toThrowWithMessage(TypeError, "Expected target argument of Proxy constructor to be object, got undefined");

        expect(() => {
            Proxy.revocable({});
        }).toThrowWithMessage(TypeError, "Expected handler argument of Proxy constructor to be object, got undefined");
    });

    test("constructor requires objects", () => {
        expect(() => {
            Proxy.revocable(1, {});
        }).toThrowWithMessage(TypeError, "Expected target argument of Proxy constructor to be object, got 1");

        expect(() => {
            Proxy.revocable({}, 1);
        }).toThrowWithMessage(TypeError, "Expected handler argument of Proxy constructor to be object, got 1");
    });
});

describe("normal behavior", () => {
    test("each result has two ordinary data properties in order", () => {
        const first = Proxy.revocable({}, {});
        const second = Proxy.revocable({}, {});
        expect(Reflect.ownKeys(second)).toEqual(["proxy", "revoke"]);
        for (const key of ["proxy", "revoke"]) {
            expect(second[key]).not.toBe(first[key]);
            expect(Object.getOwnPropertyDescriptor(second, key)).toEqual({
                value: second[key],
                writable: true,
                enumerable: true,
                configurable: true,
            });
        }
        first.revoke();
        expect(second.proxy.x).toBeUndefined();
    });

    test("returns object with 'proxy' and 'revoke' properties", () => {
        const revocable = Proxy.revocable(
            {},
            {
                get() {
                    return 42;
                },
            }
        );
        expect(typeof revocable).toBe("object");
        expect(Object.getPrototypeOf(revocable)).toBe(Object.prototype);
        expect(revocable.hasOwnProperty("proxy")).toBeTrue();
        expect(revocable.hasOwnProperty("revoke")).toBeTrue();
        expect(typeof revocable.revoke).toBe("function");
        // Can't `instanceof Proxy`, but this should do the trick :^)
        expect(revocable.proxy.foo).toBe(42);
    });

    test("'revoke' function revokes Proxy", () => {
        const revocable = Proxy.revocable({}, {});
        expect(revocable.proxy.foo).toBeUndefined();
        expect(revocable.revoke()).toBeUndefined();
        expect(() => {
            revocable.proxy.foo;
        }).toThrowWithMessage(TypeError, "An operation was performed on a revoked Proxy object");
    });

    test("'revoke' called multiple times is a noop", () => {
        const revocable = Proxy.revocable({}, {});
        expect(revocable.revoke()).toBeUndefined();
        expect(revocable.revoke()).toBeUndefined();
    });
});

test("revoked proxies release both slots and revokers release the proxy", () => {
    const proxies = [];
    const revokers = [];
    const refs = [];
    for (let i = 0; i < 50; ++i) {
        const target = {};
        const handler = {};
        const { proxy, revoke } = Proxy.revocable(target, handler);
        const other = Proxy.revocable({}, {});
        revoke();
        other.revoke();
        proxies.push(proxy);
        revokers.push(other.revoke);
        refs.push([new WeakRef(target), new WeakRef(handler), new WeakRef(other.proxy)]);
    }

    clearKeptObjects();
    gc();
    // NB: Conservative stack scanning can keep some objects alive.
    expect(refs.some(group => group.every(ref => ref.deref() === undefined))).toBeTrue();
    expect(() => proxies[0].x).toThrow(TypeError);
    expect(revokers[0]()).toBeUndefined();
});

test("revocation preserves callability and constructibility", () => {
    for (const target of [function () {}, () => 0]) {
        const { proxy, revoke } = Proxy.revocable(target, {});
        revoke();
        const outer = new Proxy(proxy, {
            apply: () => 42,
            construct: () => ({ value: 1 }),
        });
        expect(outer()).toBe(42);
        if (target.prototype) expect(new outer().value).toBe(1);
        else expect(() => new outer()).toThrow(TypeError);
        expect(() => proxy()).toThrow(TypeError);
    }
});

test("revocation during a trap lookup does not cancel the original operation", () => {
    const { proxy, revoke } = Proxy.revocable(
        { x: 42 },
        {
            get get() {
                revoke();
                gc();
            },
        }
    );
    expect(proxy.x).toBe(42);
    expect(() => proxy.x).toThrow(TypeError);
});
