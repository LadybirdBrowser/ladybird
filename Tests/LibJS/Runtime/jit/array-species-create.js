// Compiled code makes the arrays of Array.prototype.map and filter without a native frame where ArraySpeciesCreate is
// ArrayCreate, through a helper that asks the realm like the abstract operation does, and calls the abstract operation
// for everything else. Changing @@species or %Array.prototype%.constructor stops the realm from watching them for
// good, so the tests that do so come last.

function compiled(source, warmUp) {
    const f = new Function("array", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const plain = i => [1, 2, i];
const mapper = () => compiled("return array.map(x => x * 2);", plain);
const filterer = () => compiled("return array.filter(x => x & 1);", plain);

// NB: Arrays of other shapes than the warm-up's exit where the code looks up `map` or `filter`, but neither the calls
//     of ArraySpeciesCreate that the helper declines nor anything else does.
function expectFastPathKept(f, { otherShapes = false } = {}) {
    if (jit.forcesDiscards) return;
    expect(jit.isCompiled(f)).toBe(jit.enabled);
    if (!jit.forcesExits) {
        expect(jit.exitSites(f).filter(site => !(otherShapes && site === "BadShape@1"))).toEqual([]);
        expect(jit.discardCount(f)).toBe(0);
    }
}

// NB: Making the first subclass of Array changes shapes that compiled code depends on, so it happens before any
//     compile.
class MyArray extends Array {}
const subclassed = MyArray.from([1, 2]);

test("map and filter of plain arrays make plain arrays", () => {
    const map = mapper();
    const filter = filterer();
    const mapped = map([1, 2, 3]);
    expect(mapped).toEqual([2, 4, 6]);
    expect(Object.getPrototypeOf(mapped)).toBe(Array.prototype);
    expect(map([])).toEqual([]);
    const holes = map([1, , 3]);
    expect(holes.length).toBe(3);
    expect(1 in holes).toBeFalse();
    expect(filter([1, 2, 3, 5])).toEqual([1, 3, 5]);
    expect(filter([])).toEqual([]);
    const long = [];
    for (let i = 0; i < 70000; ++i) long.push(i);
    expect(map(long)[69999]).toBe(139998);
    expectFastPathKept(map);
    expectFastPathKept(filter);
});

test("arrays with their own constructor, subclasses and array-likes", () => {
    const map = mapper();
    const result = map(subclassed);
    expect(result instanceof MyArray).toBeTrue();
    expect(Array.from(result)).toEqual([2, 4]);
    const log = [];
    const own = [1, 2];
    own.constructor = {
        get [Symbol.species]() {
            log.push("species");
            return undefined;
        },
    };
    expect(map(own)).toEqual([2, 4]);
    expect(log).toEqual(["species"]);
    const nullSpecies = [3];
    nullSpecies.constructor = { [Symbol.species]: null };
    expect(map(nullSpecies)).toEqual([6]);
    const badSpecies = [3];
    badSpecies.constructor = { [Symbol.species]: 1 };
    expect(() => map(badSpecies)).toThrow(TypeError);
    const arrayLike = { length: 2, 0: 5, 1: 6 };
    const fromArrayLike = Array.prototype.map.call(arrayLike, x => x);
    expect(fromArrayLike).toEqual([5, 6]);
    expectFastPathKept(map, { otherShapes: true });
});

test("a proxy of an array reads its constructor through the proxy", () => {
    const map = mapper();
    const log = [];
    const proxy = new Proxy([1, 2], {
        get(target, key) {
            log.push(String(key));
            return target[key];
        },
    });
    expect(map(proxy)).toEqual([2, 4]);
    expect(log.slice(0, 3)).toEqual(["map", "length", "constructor"]);
});

test("a changed @@species of Array applies to arrays without their own constructor", () => {
    const map = mapper();
    const filter = filterer();
    expect(map([1])).toEqual([2]);
    const log = [];
    class Logged extends Array {
        constructor(...args) {
            super(...args);
            log.push("construct " + args.join());
        }
    }
    const original = Object.getOwnPropertyDescriptor(Array, Symbol.species);
    Object.defineProperty(Array, Symbol.species, { get: () => Logged, configurable: true });
    try {
        const mapped = map([1, 2]);
        expect(mapped instanceof Logged).toBeTrue();
        expect(filter([1, 2, 3]) instanceof Logged).toBeTrue();
        expect(log).toEqual(["construct 2", "construct 0"]);
    } finally {
        Object.defineProperty(Array, Symbol.species, original);
    }
    expect(Object.getPrototypeOf(map([1]))).toBe(Array.prototype);
});
