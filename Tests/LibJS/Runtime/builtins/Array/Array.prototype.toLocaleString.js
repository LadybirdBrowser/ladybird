test("length is 0", () => {
    expect(Array.prototype.toLocaleString).toHaveLength(0);
});

describe("normal behavior", () => {
    test("array with no elements", () => {
        expect([].toLocaleString()).toBe("");
    });

    test("array with one element", () => {
        expect(["foo"].toLocaleString()).toBe("foo");
    });

    test("array with multiple elements", () => {
        expect(["foo", "bar", "baz"].toLocaleString()).toBe("foo,bar,baz");
    });

    test("null and undefined result in empty strings", () => {
        expect([null].toLocaleString()).toBe("");
        expect([undefined].toLocaleString()).toBe("");
        expect([undefined, null].toLocaleString()).toBe(",");
    });

    test("empty values result in empty strings", () => {
        expect(new Array(1).toLocaleString()).toBe("");
        expect(new Array(3).toLocaleString()).toBe(",,");
        var a = new Array(5);
        a[2] = "foo";
        a[4] = "bar";
        expect(a.toLocaleString()).toBe(",,foo,,bar");
    });

    test("getter property is included in returned string", () => {
        var a = ["foo"];
        Object.defineProperty(a, 1, {
            get() {
                return "bar";
            },
        });
        expect(a.toLocaleString()).toBe("foo,bar");
    });

    test("array with elements that have a custom toString() function", () => {
        var toStringCalled = 0;
        var o = {
            toString() {
                toStringCalled++;
                return "o";
            },
        };
        expect([o, undefined, o, null, o].toLocaleString()).toBe("o,,o,,o");
        expect(toStringCalled).toBe(3);
    });

    test("array with circular references", () => {
        const a = ["foo", [], [1, 2, []], ["bar"]];
        a[1] = a;
        a[2][2] = a;
        // [ "foo", <circular>, [ 1, 2, <circular> ], [ "bar" ] ]
        expect(a.toLocaleString()).toBe("foo,,1,2,,bar");
    });

    test("with options", () => {
        expect([12, 34].toLocaleString("en")).toBe("12,34");
        expect([12, 34].toLocaleString("ar-u-nu-arab")).toBe("\u0661\u0662,\u0663\u0664");

        expect([0.234].toLocaleString("en", { style: "percent" })).toBe("23%");
        expect([0.234].toLocaleString("ar-u-nu-arab", { style: "percent" })).toBe("\u0662\u0663\u066a\u061c");
    });
});

// Use a fresh realm for each change. Restoring toString doesn't re-enable the string conversion shortcut.
test("a borrowed Object.prototype.toLocaleString looks up toString in its own realm", () => {
    const realm = createRealm();
    const other = createRealm();
    other.String.prototype.toString = () => "other";
    realm.Object.prototype.toLocaleString = other.Object.prototype.toLocaleString;
    expect(realm.Array.of("a", "b").toLocaleString()).toBe("other,other");
});

test("string elements use a replacement String.prototype.toString", () => {
    const realm = createRealm();
    const array = realm.Array.of("a", "b");
    expect(array.toLocaleString()).toBe("a,b");
    realm.String.prototype.toString = () => "changed";
    expect(array.toLocaleString()).toBe("changed,changed");
});

test("string elements use a replacement Object.prototype.toLocaleString from the same realm", () => {
    const realm = createRealm();
    realm.Object.prototype.toLocaleString = realm.String.prototype.toUpperCase;
    expect(realm.Array.of("a", "b").toLocaleString()).toBe("A,B");
});

test("a String.prototype.toLocaleString getter can fill a hole before it is visited", () => {
    const realm = createRealm();
    const { toLocaleString } = realm.Array.prototype;
    const array = ["a", , "b", null];
    expect(toLocaleString.call(array)).toBe("a,,b,");
    Object.defineProperty(realm.String.prototype, "toLocaleString", {
        get() {
            array[1] = "inserted";
            return function (locales, options) {
                return this + locales + options.suffix;
            };
        },
    });
    expect(toLocaleString.call(array, "L", { suffix: "!" })).toBe("aL!,insertedL!,bL!,");
});
