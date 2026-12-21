// Compiled code makes the objects of Object.create(prototype) through a runtime helper, which makes them like the
// builtin does: also for the first object with a prototype, which makes the shape of the prototype a prototype shape.
// What the calls return must be the interpreter's for prototypes of every kind, with and without a second argument,
// and before and after the shapes of the prototypes change.

const show = object => {
    if (typeof object !== "object" || object === null) return String(object);
    const prototype = Object.getPrototypeOf(object);
    return [
        prototype === null ? "null" : (prototype.name ?? "unnamed"),
        Object.keys(object).join("/"),
        object.inherited,
        Object.isExtensible(object),
    ].join(" ");
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function create(prototype) {
    const object = Object.create(prototype);
    object.own = 1;
    return object;
}
function createWithProperties(prototype, properties) {
    return Object.create(prototype, properties);
}
function createWithUndefined(prototype) {
    return Object.create(prototype, undefined);
}

const prototypes = [{ name: "a", inherited: 1 }, null, Object.prototype, { name: "b" }];
let sum = 0;
for (let i = 0; i < 2000; ++i) {
    sum += call(create, prototypes[i & 3]).length;
    sum += call(createWithUndefined, prototypes[i & 3]).length;
    sum += call(
        createWithProperties,
        prototypes[i & 3],
        i & 4 ? undefined : { x: { value: i, enumerable: true } }
    ).length;
}
console.log("warm", sum);

// Every call makes the first object with a new prototype.
let firsts = 0;
for (let i = 0; i < 500; ++i) {
    const prototype = { name: "p" + i, inherited: i };
    const object = create(prototype);
    if (Object.getPrototypeOf(object) === prototype && object.inherited === i) ++firsts;
    prototype.added = i;
    if (object.added === i) ++firsts;
}
console.log("firsts", firsts);

const fresh = () => [
    { name: "fresh", inherited: "fresh" },
    Object.freeze({ name: "frozen" }),
    Object.assign(Object.create(null), { name: "dictionary-ish", inherited: 2 }),
    function named() {},
    class K {},
    [1, 2],
    new Proxy({ name: "proxy" }, {}),
    new Proxy({ name: "proxy with traps" }, { get: (t, k) => (k === "inherited" ? "trapped" : t[k]) }),
    Array.prototype,
    Function.prototype,
    null,
    undefined,
    1,
    "string",
    true,
    Symbol("symbol"),
    10n,
];
for (const prototype of fresh()) {
    console.log("first", call(create, prototype), "|", call(create, prototype));
    console.log("undefined", call(createWithUndefined, prototype));
    console.log("properties", call(createWithProperties, prototype, { y: { value: 2, enumerable: true } }));
    console.log("bad properties", call(createWithProperties, prototype, null));
}

// The prototype of a new object is the one passed, also after it changes.
const changing = { name: "changing" };
console.log("before", call(create, changing));
changing.inherited = "added";
console.log("added", call(create, changing));
Object.setPrototypeOf(changing, { inherited: "from its prototype" });
delete changing.inherited;
console.log("reparented", call(create, changing));
Object.defineProperty(changing, "inherited", { get: () => "getter" });
console.log("accessor", call(create, changing));

// Objects created before and after other objects change shape keep theirs.
const early = create(prototypes[0]);
const plain = { a: 1 };
const fromPlain = create(plain);
plain.b = 2;
delete plain.a;
const late = create(plain);
console.log("shapes", show(early), show(fromPlain), show(late), fromPlain.b, late.a);

const objects = [];
for (let i = 0; i < 100; ++i) objects.push(create(prototypes[i & 3]));
console.log("distinct", new Set(objects).size, objects.filter(object => object.own === 1).length);

// The first object with a prototype changes the shape of the prototype, which compiled code that read it before must
// notice.
function createAndRead(q) {
    const before = q.m;
    const object = Object.create(q);
    q.n = before + 1;
    return [before, q.m, q.n, object.n, Object.getPrototypeOf(object) === q].join(" ");
}
const read = [];
for (let i = 0; i < 300; ++i) read.push(createAndRead({ m: i }));
console.log("read", read.slice(-3).join(","));

// Extra and missing arguments.
const withExtra = p => Object.create(p, undefined, 3);
const withNone = () => Object.create();
let extra = 0;
for (let i = 0; i < 300; ++i) {
    extra += Object.getPrototypeOf(withExtra(prototypes[0])) === prototypes[0] ? 1 : 0;
    extra += call(withNone) === "threw TypeError" ? 1 : 0;
}
console.log("extra and missing arguments", extra);
