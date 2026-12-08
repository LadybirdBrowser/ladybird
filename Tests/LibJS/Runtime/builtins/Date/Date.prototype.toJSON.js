test("serializes valid and invalid dates", () => {
    expect(new Date(0).toJSON()).toBe("1970-01-01T00:00:00.000Z");
    expect(new Date(NaN).toJSON()).toBeNull();
});

test("uses the same boxed receiver for primitive conversion and toISOString", () => {
    "use strict";

    let boxed;
    Object.defineProperties(Number.prototype, {
        [Symbol.toPrimitive]: {
            configurable: true,
            value(hint) {
                expect(hint).toBe("number");
                expect(this instanceof Number).toBeTrue();
                boxed = this;
                return this.valueOf();
            },
        },
        toISOString: {
            configurable: true,
            get() {
                expect(this).toBe(boxed);
                return function () {
                    expect(this).toBe(boxed);
                    return "serialized";
                };
            },
        },
    });

    try {
        expect(Date.prototype.toJSON.call(42)).toBe("serialized");
    } finally {
        delete Number.prototype[Symbol.toPrimitive];
        delete Number.prototype.toISOString;
    }
});
