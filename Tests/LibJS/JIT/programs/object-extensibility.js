// Compiled code answers Object.isExtensible, Reflect.isExtensible, Object.isFrozen and Object.isSealed of ordinary
// objects through runtime helpers without native frames, and calls the builtins for the rest. What they give or throw
// must be the interpreter's for values of every kind, also when the kinds change and objects change their
// extensibility and attributes in compiled code, for calls through call(), and when the builtins are replaced.

const log = [];

function answers(value) {
    const results = [];
    for (const f of [Object.isExtensible, Reflect.isExtensible, Object.isFrozen, Object.isSealed]) {
        try {
            results.push(f(value) ? 1 : 0);
        } catch (e) {
            results.push(e.constructor.name);
        }
    }
    return results.join("");
}

const isExtensible = value => Object.isExtensible(value);
const reflectIsExtensible = value => Reflect.isExtensible(value);
const isFrozen = value => Object.isFrozen(value);
const isSealed = value => Object.isSealed(value);
const throughCall = value => [
    Object.isExtensible.call(null, value),
    Object.isFrozen.call(undefined, value),
    Object.isSealed.call(value, value),
];

function attempt(f, value) {
    try {
        return String(f(value));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function all(value) {
    return [isExtensible, reflectIsExtensible, isFrozen, isSealed, throughCall].map(f => attempt(f, value)).join(" ");
}

function values() {
    class WithPrivate {
        #field = 1;
        visible = 2;
    }
    const nonConfigurable = { a: 1 };
    Object.defineProperty(nonConfigurable, "b", { value: 2, writable: true, configurable: false });
    Object.preventExtensions(nonConfigurable);
    const readOnly = { a: 1 };
    Object.defineProperty(readOnly, "a", { writable: false, configurable: false });
    Object.preventExtensions(readOnly);
    const accessors = {
        get a() {
            return 1;
        },
    };
    Object.freeze(accessors);
    const dictionary = {};
    for (let i = 0; i < 100; ++i) dictionary["p" + i] = i;
    for (let i = 0; i < 90; ++i) delete dictionary["p" + i];
    Object.freeze(dictionary);
    const symbolKeyed = { [Symbol.iterator]: 1 };
    Object.seal(symbolKeyed);
    const logging = new Proxy(
        {},
        {
            isExtensible(target) {
                log.push("isExtensible trap");
                return Reflect.isExtensible(target);
            },
            ownKeys(target) {
                log.push("ownKeys trap");
                return Reflect.ownKeys(target);
            },
        }
    );
    return [
        { a: 1 },
        Object.preventExtensions({ a: 1 }),
        Object.freeze({ a: 1 }),
        Object.seal({ a: 1 }),
        Object.freeze({}),
        [1, 2],
        Object.freeze([1, 2]),
        Object.preventExtensions([1, 2]),
        Object.freeze([]),
        function () {},
        Object.freeze(function () {}),
        Object.freeze(new WithPrivate()),
        Object.seal(new WithPrivate()),
        nonConfigurable,
        readOnly,
        accessors,
        dictionary,
        symbolKeyed,
        Object.freeze(new String("ab")),
        Object.freeze(new Uint8Array(0)),
        Object.freeze(Object.create(null)),
        logging,
        Object.preventExtensions(new Proxy({}, {})),
        Math,
        globalThis,
        1,
        "s",
        undefined,
        null,
        Symbol("s"),
        10n,
    ];
}

// Ordinary objects of one kind, then of others.
let total = 0;
const plain = [{ a: 1 }, { b: 2 }, Object.freeze({ c: 3 })];
for (let i = 0; i < 1000; ++i) {
    const object = plain[i % 3];
    total += isExtensible(object) + 2 * reflectIsExtensible(object) + 4 * isFrozen(object) + 8 * isSealed(object);
}
print("plain", total);

for (let round = 0; round < 3; ++round) print("all", values().map(all));
print("answers", values().map(answers));
print("proxy traps", log.length);

// Objects that change in compiled code.
const changing = { a: 1, b: 2 };
const seen = [];
for (let i = 0; i < 1000; ++i) {
    if (i === 300) Object.preventExtensions(changing);
    if (i === 500) Object.defineProperty(changing, "a", { configurable: false });
    if (i === 600) Object.defineProperty(changing, "b", { configurable: false });
    if (i === 700) Object.defineProperty(changing, "a", { writable: false });
    if (i === 800) Object.defineProperty(changing, "b", { writable: false });
    const answer = "" + isExtensible(changing) + isSealed(changing) + isFrozen(changing);
    if (seen[seen.length - 1] !== answer) seen.push(answer);
}
print("changing", seen);

const growing = [];
const grown = [];
for (let i = 0; i < 1000; ++i) {
    if (i === 400) growing.push(1);
    if (i === 600) Object.seal(growing);
    if (i === 800) Object.freeze(growing);
    const answer = "" + isExtensible(growing) + isSealed(growing) + isFrozen(growing);
    if (grown[grown.length - 1] !== answer) grown.push(answer);
}
print("growing", grown);

// Replaced builtins are called instead.
function replacedExtensible(value) {
    return Object.isExtensible(value);
}
function replacedFrozen(value) {
    return Object.isFrozen(value);
}
function replacedReflect(value) {
    return Reflect.isExtensible(value);
}
for (let i = 0; i < 1000; ++i) replacedExtensible({}) + replacedFrozen({}) + replacedReflect({});
const originals = [Object.isExtensible, Object.isFrozen, Reflect.isExtensible];
Object.isExtensible = () => "replaced isExtensible";
Object.isFrozen = () => "replaced isFrozen";
Reflect.isExtensible = () => "replaced Reflect.isExtensible";
const replaced = [replacedExtensible({}), replacedFrozen({}), replacedReflect({})];
[Object.isExtensible, Object.isFrozen, Reflect.isExtensible] = originals;
print("replaced", replaced, [replacedExtensible({}), replacedFrozen({}), replacedReflect({})]);

// Where the helpers decline in an inlined callee, the builtins run without its frame, and what they throw must have
// the stack and see the caller that the interpreter gives.
function innerReflect(value) {
    return Reflect.isExtensible(value);
}
function outerReflect(value) {
    return innerReflect(value);
}
function innerFrozen(value) {
    return Object.isFrozen(value);
}
function outerFrozen(value) {
    return innerFrozen(value);
}
const stackFunctions = error =>
    error.stack
        .split("\n")
        .slice(1, 4)
        .map(line => line.trim().split(" ")[1])
        .join(",");
const declined = [];
for (let i = 0; i < 1000; ++i) {
    const value = i % 3 === 0 ? i : new Proxy({}, {});
    try {
        outerReflect(value);
    } catch (e) {
        if (i === 999) declined.push(e.constructor.name, stackFunctions(e));
    }
    if (outerFrozen(i % 2 ? Object.freeze([i]) : new Proxy(Object.freeze({}), {})) !== true)
        declined.push("not frozen");
}
print("declined", declined);

function readFreezeWrite(array) {
    const value = array[0];
    Object.freeze(array);
    try {
        array[0] = 15;
    } catch {}
    return value + array[0];
}
function sealAndTest(array) {
    const extensible = Object.isExtensible(array);
    Object.seal(array);
    return extensible && !Object.isExtensible(array) && !Reflect.deleteProperty(array, 0);
}
function preventThenStore(object) {
    Object.preventExtensions(object);
    try {
        object.extra = 124;
    } catch {}
    return Object.hasOwn(object, "extra");
}
let afterChanges = 0;
for (let i = 0; i < 1500; ++i) {
    afterChanges += readFreezeWrite([i, 2]);
    afterChanges += sealAndTest([i, 2]);
    afterChanges += preventThenStore({ x: i });
}
print("integrity changes", afterChanges);

function change(object) {
    return Object.freeze(Object.seal(Object.preventExtensions(object)));
}

let traps = 0;
const handler = {
    preventExtensions(target) {
        ++traps;
        return Reflect.preventExtensions(target);
    },
};
for (let i = 0; i < 1000; ++i) {
    const object = i % 4 === 0 ? new Proxy({ a: i }, handler) : i % 4 === 1 ? { a: i } : i % 4 === 2 ? i : undefined;
    if (change(object) !== object || !Object.isFrozen(object)) throw new Error("integrity");
}
print("preventExtensions traps", traps);
