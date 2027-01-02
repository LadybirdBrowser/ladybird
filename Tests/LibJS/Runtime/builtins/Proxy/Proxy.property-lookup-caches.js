// A plain object whose prototype was set after its creation, like the objects below, must not make a property lookup
// cache answer for a Proxy object.
function plainObject() {
    const object = Object.create(null);
    Object.setPrototypeOf(object, Object.prototype);
    return object;
}

describe("a property lookup cache that saw a plain object", () => {
    test("does not skip the get trap for an inherited property", () => {
        Object.prototype.inheritedForGetTest = "inherited";
        try {
            const read = object => object.inheritedForGetTest;
            const proxy = new Proxy({}, { get: () => "intercepted" });
            for (let i = 0; i < 100; ++i) expect(read(plainObject())).toBe("inherited");
            for (let i = 0; i < 100; ++i) expect(read(proxy)).toBe("intercepted");
        } finally {
            delete Object.prototype.inheritedForGetTest;
        }
    });

    test("does not skip the get trap for an inherited getter", () => {
        Object.defineProperty(Object.prototype, "getterForGetTest", { get: () => "getter", configurable: true });
        try {
            const read = object => object.getterForGetTest;
            const proxy = new Proxy({}, { get: () => "intercepted" });
            for (let i = 0; i < 100; ++i) expect(read(plainObject())).toBe("getter");
            for (let i = 0; i < 100; ++i) expect(read(proxy)).toBe("intercepted");
        } finally {
            delete Object.prototype.getterForGetTest;
        }
    });

    test("does not skip the set trap for an inherited setter", () => {
        let setterCalls = 0;
        Object.defineProperty(Object.prototype, "setterForSetTest", { set: () => ++setterCalls, configurable: true });
        try {
            let trapCalls = 0;
            const write = object => {
                object.setterForSetTest = 1;
            };
            const proxy = new Proxy({}, { set: () => ++trapCalls });
            for (let i = 0; i < 100; ++i) write(plainObject());
            for (let i = 0; i < 100; ++i) write(proxy);
            expect(setterCalls).toBe(100);
            expect(trapCalls).toBe(100);
        } finally {
            delete Object.prototype.setterForSetTest;
        }
    });

    test("does not skip the has trap", () => {
        Object.prototype.inheritedForHasTest = 1;
        try {
            const has = object => "inheritedForHasTest" in object;
            const proxy = new Proxy({}, { has: () => false });
            for (let i = 0; i < 100; ++i) expect(has(plainObject())).toBeTrue();
            for (let i = 0; i < 100; ++i) expect(has(proxy)).toBeFalse();
        } finally {
            delete Object.prototype.inheritedForHasTest;
        }
    });

    test("does not skip the get trap of a handler that is a Proxy object", () => {
        Object.prototype.get = () => "inherited";
        try {
            expect(new Proxy({}, plainObject()).foo).toBe("inherited");
            const handler = new Proxy({}, { get: () => () => "intercepted" });
            expect(new Proxy({}, handler).foo).toBe("intercepted");
        } finally {
            delete Object.prototype.get;
        }
    });
});

test("a forwarded write observes changes to the receiver's traps", () => {
    const target = { x: 0 };
    const prototype = {};
    const handler = Object.create(prototype);
    const proxy = new Proxy(target, handler);
    function write(value) {
        return Reflect.set(target, "x", value, proxy);
    }
    for (let i = 0; i < 100; ++i) expect(write(i)).toBeTrue();
    expect(target.x).toBe(99);

    const events = [];
    Object.defineProperty(prototype, "getOwnPropertyDescriptor", {
        get() {
            events.push("getOwnPropertyDescriptor");
            handler.defineProperty = () => {
                events.push("defineProperty");
                return false;
            };
            return undefined;
        },
    });
    expect(write(100)).toBeFalse();
    expect(events).toEqual(["getOwnPropertyDescriptor", "defineProperty"]);
    expect(target.x).toBe(99);
});

test("forwarded writes respect the receiver and its identity", () => {
    const target = { x: 0 };
    const handler = { getOwnPropertyDescriptor: null, defineProperty: null };
    const proxy = new Proxy(target, handler);
    for (let i = 0; i < 100; ++i) proxy.x = i;
    const other = { x: 0 };
    expect(Reflect.set(target, "x", 1, new Proxy(other, handler))).toBeTrue();
    expect(other.x).toBe(1);
    expect(target.x).toBe(99);

    let receiver;
    Object.defineProperty(target, "x", {
        set(value) {
            receiver = this;
        },
    });
    proxy.x = 2;
    expect(receiver).toBe(proxy);
});
