// The properties of built-in objects come from tables that all realms share, and their values are made when something
// first looks them up. Nothing of that may be observable, whatever happens to a property before its first lookup.
// Each test uses the builtins of a realm of its own, which nothing has looked at yet.

test("lookups give the same value every time, and each realm has its own", () => {
    const first = createRealm();
    const second = createRealm();
    expect(first.Map.prototype.get).toBe(first.Map.prototype.get);
    expect(first.Map.prototype.get).not.toBe(second.Map.prototype.get);
    expect(Object.getPrototypeOf(first.Map.prototype.get)).toBe(first.Function.prototype);
    expect(first.isNaN).toBe(first.isNaN);
    expect(first.isNaN).not.toBe(second.isNaN);
    expect(new first.Map([[1, 2]]).get(1)).toBe(2);
});

test("a change in one realm does not reach another", () => {
    const first = createRealm();
    const second = createRealm();
    first.Array.prototype.at = 1;
    delete first.Array.prototype.fill;
    first.Array.prototype.extra = 2;
    Object.defineProperty(first.Array.prototype, "flat", { enumerable: true });
    const third = createRealm();
    for (const realm of [second, third]) {
        expect(typeof realm.Array.prototype.at).toBe("function");
        expect(typeof realm.Array.prototype.fill).toBe("function");
        expect("extra" in realm.Array.prototype).toBeFalse();
        expect(Object.keys(realm.Array.prototype)).toEqual([]);
        expect(realm.Array.prototype.fill.call([1, 2], 3)).toEqual([3, 3]);
    }
    expect(Object.keys(first.Array.prototype)).toEqual(["extra", "flat"].sort((a, b) => (a === "flat" ? -1 : 1)));
});

test("assignment before the first lookup", () => {
    const realm = createRealm();
    realm.Math.sin = 5;
    expect(realm.Math.sin).toBe(5);
    expect(Object.getOwnPropertyDescriptor(realm.Math, "sin")).toEqual({
        value: 5,
        writable: true,
        enumerable: false,
        configurable: true,
    });
    expect(realm.Math.cos(0)).toBe(1);
});

test("constants stay constant", () => {
    const realm = createRealm();
    expect(Reflect.set(realm.Math, "PI", 3)).toBeFalse();
    expect(Reflect.deleteProperty(realm.Math, "PI")).toBeFalse();
    expect(Reflect.defineProperty(realm.Math, "PI", { value: 3 })).toBeFalse();
    expect(Reflect.set(realm.Map, "prototype", {})).toBeFalse();
    expect(realm.Math.PI).toBe(Math.PI);
    expect(Object.is(realm.Number.NaN, NaN)).toBeTrue();
});

test("deletion before the first lookup", () => {
    const realm = createRealm();
    const names = Reflect.ownKeys(realm.String.prototype);
    expect(delete realm.String.prototype.at).toBeTrue();
    expect("at" in realm.String.prototype).toBeFalse();
    expect(realm.String.prototype.at).toBeUndefined();
    expect(Reflect.ownKeys(realm.String.prototype)).toEqual(names.filter(name => name !== "at"));

    // The properties after the deleted one have moved, and still get their values.
    for (const name of names) {
        if (name === "at" || name === "length" || name === "constructor") continue;
        const value = realm.String.prototype[name];
        expect(typeof value).toBe("function");
        if (typeof name === "string" && !/^trim(Left|Right)$/.test(name)) expect(value.name).toBe(name);
    }

    realm.String.prototype.at = "again";
    expect(
        Reflect.ownKeys(realm.String.prototype)
            .filter(name => typeof name === "string")
            .at(-1)
    ).toBe("at");
});

test("deletion of every property", () => {
    const realm = createRealm();
    for (const object of [realm.Set.prototype, realm.JSON, realm.Reflect, realm.Date.prototype]) {
        for (const key of Reflect.ownKeys(object)) expect(delete object[key]).toBeTrue();
        expect(Reflect.ownKeys(object)).toEqual([]);
        object.a = 1;
        expect(Reflect.ownKeys(object)).toEqual(["a"]);
        expect(object.a).toBe(1);
    }
});

test("redefinition before the first lookup", () => {
    const realm = createRealm();
    const prototype = realm.Map.prototype;
    const names = Reflect.ownKeys(prototype);

    // Only the attributes change.
    Object.defineProperty(prototype, "get", { enumerable: true });
    expect(Object.keys(prototype)).toEqual(["get"]);
    expect(prototype.get.name).toBe("get");
    expect(Object.getOwnPropertyDescriptor(prototype, "get").writable).toBeTrue();

    // A method becomes an accessor, and an accessor a value.
    Object.defineProperty(prototype, "has", {
        get() {
            return 42;
        },
    });
    expect(prototype.has).toBe(42);
    Object.defineProperty(prototype, "size", { value: 7 });
    expect(prototype.size).toBe(7);

    expect(Reflect.ownKeys(prototype)).toEqual(names);
    expect(prototype.set.name).toBe("set");
});

test("one function of an accessor changes before the first lookup", () => {
    const realm = createRealm();
    const setter = () => {};
    Object.defineProperty(realm.Map.prototype, "size", { set: setter });
    const descriptor = Object.getOwnPropertyDescriptor(realm.Map.prototype, "size");
    expect(descriptor.set).toBe(setter);
    expect(descriptor.get.name).toBe("get size");
    expect(new realm.Map([[1, 2]]).size).toBe(1);

    const symbolSetter = () => {};
    Object.defineProperty(realm.Map, Symbol.species, { set: symbolSetter });
    const symbolDescriptor = Object.getOwnPropertyDescriptor(realm.Map, Symbol.species);
    expect(symbolDescriptor.set).toBe(symbolSetter);
    expect(symbolDescriptor.get.name).toBe("get [Symbol.species]");
    expect(realm.Map[Symbol.species]).toBe(realm.Map);

    realm.Object.prototype.__defineSetter__.call(realm.Set.prototype, "size", setter);
    expect(Object.getOwnPropertyDescriptor(realm.Set.prototype, "size").set).toBe(setter);
});

test("the functions of an accessor keep their identity", () => {
    const realm = createRealm();
    const getter = Object.getOwnPropertyDescriptor(realm.RegExp.prototype, "flags").get;
    expect(Object.getOwnPropertyDescriptor(realm.RegExp.prototype, "flags").get).toBe(getter);
    const speciesGetter = Object.getOwnPropertyDescriptor(realm.Array, Symbol.species).get;
    expect(Object.getOwnPropertyDescriptor(realm.Array, Symbol.species).get).toBe(speciesGetter);
    expect(new realm.RegExp("a", "gi").flags).toBe("gi");
});

test("properties with the same value", () => {
    const pairs = [
        [realm => realm.Array.prototype, "values", Symbol.iterator],
        [realm => realm.Map.prototype, "entries", Symbol.iterator],
        [realm => realm.Set.prototype, "values", Symbol.iterator],
        [realm => realm.Set.prototype, "values", "keys"],
        [realm => realm.String.prototype, "trimStart", "trimLeft"],
        [realm => realm.String.prototype, "trimEnd", "trimRight"],
        [realm => realm.Date.prototype, "toUTCString", "toGMTString"],
        [realm => realm.Object.getPrototypeOf(realm.Uint8Array.prototype), "values", Symbol.iterator],
        [realm => realm.DisposableStack.prototype, "dispose", Symbol.dispose],
    ];
    for (const [get, target, alias] of pairs) {
        // Whichever comes first.
        let object = get(createRealm());
        expect(object[target]).toBe(object[alias]);
        object = get(createRealm());
        expect(object[alias]).toBe(object[target]);
        expect(object[alias].name).toBe(target);

        // One of them changes, or goes away, before the first lookup of the other.
        object = get(createRealm());
        object[target] = 1;
        expect(object[alias].name).toBe(target);
        expect(object[target]).toBe(1);
        object = get(createRealm());
        object[alias] = 1;
        expect(object[target].name).toBe(target);
        expect(object[alias]).toBe(1);
        object = get(createRealm());
        delete object[target];
        expect(object[alias].name).toBe(target);
        expect(target in object).toBeFalse();
        object = get(createRealm());
        delete object[alias];
        expect(object[target].name).toBe(target);
        expect(Object.hasOwn(object, alias)).toBeFalse();

        // One of them moves to another place and comes back as something else.
        object = get(createRealm());
        delete object[alias];
        object[alias] = "new";
        expect(object[target].name).toBe(target);
        expect(object[alias]).toBe("new");
    }
});

test("properties of different objects with the same value", () => {
    let realm = createRealm();
    expect(realm.Number.parseInt).toBe(realm.parseInt);
    expect(realm.Number.parseFloat).toBe(realm.parseFloat);
    expect(realm.Object.getPrototypeOf(realm.Uint8Array.prototype).toString).toBe(realm.Array.prototype.toString);

    realm = createRealm();
    realm.parseInt = 1;
    realm.Array.prototype.toString = 2;
    expect(realm.Number.parseInt("12")).toBe(12);
    expect(realm.Object.getPrototypeOf(realm.Uint8Array.prototype).toString.name).toBe("toString");
});

test("internal users of builtins ignore changes", () => {
    const realm = createRealm();
    realm.Object.prototype.toString = () => "changed";
    const array = realm.Array(1, 2);
    array.join = undefined;
    expect(array.toString()).toBe("[object Array]");
});

test("frozen, sealed and non-extensible builtins", () => {
    const realm = createRealm();
    const names = Reflect.ownKeys(realm.Math);
    Object.freeze(realm.Math);
    expect(Object.isFrozen(realm.Math)).toBeTrue();
    expect(Reflect.ownKeys(realm.Math)).toEqual(names);
    expect(realm.Math.max(1, 2)).toBe(2);
    expect(Reflect.set(realm.Math, "max", 1)).toBeFalse();
    expect(Reflect.deleteProperty(realm.Math, "min")).toBeFalse();

    Object.seal(realm.Reflect);
    expect(Object.isSealed(realm.Reflect)).toBeTrue();
    expect(realm.Reflect.has({ a: 1 }, "a")).toBeTrue();
    realm.Reflect.get = 1;
    expect(realm.Reflect.get).toBe(1);
    expect(Reflect.deleteProperty(realm.Reflect, "get")).toBeFalse();

    Object.preventExtensions(realm.JSON);
    expect(Reflect.set(realm.JSON, "extra", 1)).toBeFalse();
    expect(realm.JSON.stringify([1])).toBe("[1]");

    Object.freeze(realm.Array.prototype);
    expect(
        realm
            .Array(3, 4)
            .map(x => x + 1)
            .join()
    ).toBe("4,5");
});

test("setting the prototype of a builtin", () => {
    const realm = createRealm();
    Object.setPrototypeOf(realm.Map.prototype, { inherited: 1 });
    expect(realm.Map.prototype.inherited).toBe(1);
    expect(new realm.Map().inherited).toBe(1);
    expect(realm.Map.prototype.get.name).toBe("get");
    Object.setPrototypeOf(realm.Math, null);
    expect(realm.Math.toString).toBeUndefined();
    expect(realm.Math.abs(-1)).toBe(1);
});

test("copying builtins", () => {
    const realm = createRealm();
    Object.defineProperty(realm.Math, "tan", { enumerable: true });
    expect(Object.assign({}, realm.Math).tan).toBe(realm.Math.tan);
    expect({ ...realm.Math }.tan).toBe(realm.Math.tan);
    expect(Object.entries(realm.Math)).toEqual([["tan", realm.Math.tan]]);
    const descriptors = Object.getOwnPropertyDescriptors(realm.Reflect);
    expect(descriptors.apply.value).toBe(realm.Reflect.apply);
    const { sqrt, ...rest } = realm.Math;
    expect(sqrt(4)).toBe(2);
    expect(rest.tan).toBe(realm.Math.tan);
    const consoleMethods = { ...createRealm().console };
    expect(Object.keys(consoleMethods)).toContain("log");
    expect(Object.values(consoleMethods).every(value => typeof value === "function")).toBeTrue();
});

test("the global object", () => {
    const realm = createRealm();
    const names = Reflect.ownKeys(realm);
    expect(names.slice(0, 3)).toEqual(["eval", "isFinite", "isNaN"]);
    realm.added = 1;
    expect(delete realm.escape).toBeTrue();
    expect(Reflect.ownKeys(realm)).toEqual([...names.filter(name => name !== "escape"), "added"]);
    expect(realm.added).toBe(1);
    expect(realm.unescape("%41")).toBe("A");
    expect(delete realm.added).toBeTrue();
    expect(Reflect.ownKeys(realm)).toEqual(names.filter(name => name !== "escape"));
    Object.defineProperty(realm, "Map", { enumerable: true });
    expect(typeof realm.Map).toBe("function");
    expect(realm.eval("typeof Map + typeof escape")).toBe("functionundefined");
    expect(Object.getOwnPropertyDescriptor(realm, "undefined")).toEqual({
        value: undefined,
        writable: false,
        enumerable: false,
        configurable: false,
    });
});

test("adding to the global object before changing its first properties", () => {
    const realm = createRealm();
    for (let i = 0; i < 300; ++i) realm["variable" + i] = i;
    for (let i = 0; i < 300; i += 3) expect(delete realm["variable" + i]).toBeTrue();
    for (let i = 0; i < 300; ++i) expect(realm["variable" + i]).toBe(i % 3 ? i : undefined);
    Object.defineProperty(realm, "variable1", { enumerable: false });
    expect(Object.keys(realm).includes("variable1")).toBeFalse();
    expect(Object.keys(realm).filter(name => name.startsWith("variable")).length).toBe(199);
    expect(delete realm.Array).toBeTrue();
    for (let i = 0; i < 300; ++i) expect(realm["variable" + i]).toBe(i % 3 ? i : undefined);
    expect(typeof realm.Set).toBe("function");
    expect(realm.eval("isNaN(NaN)")).toBeTrue();
});

test("scripts of a realm that change builtins", () => {
    const realm = createRealm();
    expect(
        realm.eval(`
            function f(map) { return map.get(1); }
            let results = [];
            for (let i = 0; i < 2000; ++i) results = f(new Map([[1, i]]));
            Map.prototype.get = () => "changed";
            results + " " + f(new Map());
        `)
    ).toBe("1999 changed");
    expect(
        createRealm().eval(`
            var isNaN = () => "mine";
            function parseInt() { return "mine"; }
            [isNaN(), parseInt(), typeof isFinite].join()
        `)
    ).toBe("mine,mine,function");
});

test("iteration after changes before the first use", () => {
    let realm = createRealm();
    realm.Map.prototype.entries = null;
    expect([...new realm.Map([[1, 2]])]).toEqual([[1, 2]]);

    realm = createRealm();
    realm.Map.prototype[Symbol.iterator] = function* () {
        yield "mine";
    };
    expect(realm.eval("[...new Map([[1, 2]])]").join()).toBe("mine");
    expect(realm.eval("[...new Map([[1, 2]]).entries()]").join()).toBe("1,2");

    realm = createRealm();
    realm.eval("Object.getPrototypeOf(new Set().values()).next = () => ({ done: true })");
    expect(realm.eval("[...new Set([1, 2])].length")).toBe(0);
    expect(createRealm().eval("[...new Set([1, 2])].length")).toBe(2);
});

test("collecting garbage before the first use", () => {
    const realm = createRealm();
    delete realm.Array.prototype.at;
    gc();
    expect(realm.Array.prototype.concat.name).toBe("concat");
    gc();
    expect(realm.eval("[1, 2].concat([3]).length")).toBe(3);
});

test("the last properties of a table go away before the first use of the others", () => {
    for (const path of ["Math", "Reflect", "Map", "Map.prototype", "Array.prototype"]) {
        const expected = createRealm().eval(path);
        const object = createRealm().eval(path);
        const keys = Reflect.ownKeys(object).filter(key => Object.getOwnPropertyDescriptor(expected, key).configurable);
        const last = keys.pop();
        object.temporary = 1;
        expect(delete object.temporary).toBeTrue();
        expect(delete object[last]).toBeTrue();
        expect(Object.hasOwn(object, last)).toBeFalse();
        for (const key of keys) {
            const descriptor = Object.getOwnPropertyDescriptor(object, key);
            const expectedDescriptor = Object.getOwnPropertyDescriptor(expected, key);
            expect(Object.keys(descriptor)).toEqual(Object.keys(expectedDescriptor));
            for (const part of ["value", "get", "set"]) {
                expect(typeof descriptor[part]).toBe(typeof expectedDescriptor[part]);
                expect(descriptor[part]?.name).toBe(expectedDescriptor[part]?.name);
            }
        }
    }
});

test("asking whether a global object has a constructor before looking it up", () => {
    const hasOwn = (object, key) => Object.hasOwn(object, key);
    const get = (object, key) => object[key];
    for (let i = 0; i < 50; ++i) {
        const realm = createRealm();
        for (const key of ["Set", "Map", "Promise", "isNaN"]) {
            for (let j = 0; j < 20; ++j) {
                if (!hasOwn(realm, key)) expect().fail("the global object has no " + key);
            }
            expect(typeof get(realm, key)).toBe("function");
        }
    }
});
