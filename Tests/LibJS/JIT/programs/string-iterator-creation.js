// Compiled code makes the String iterators of for-of loops and destructuring of strings without calling
// %String.prototype%[@@iterator], while it and the next method of String iterators are the builtins. What the loops
// see must be the interpreter's when either is replaced, deleted or made an accessor after the code was compiled.

const show = value => {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]";
    // NB: Lone surrogates print as replacement characters, so code units past ASCII are shown as numbers.
    if (typeof value === "string") {
        let shown = "";
        for (let i = 0; i < value.length; ++i) {
            const unit = value.charCodeAt(i);
            shown += unit < 0x7f ? value[i] : "U+" + unit.toString(16);
        }
        return shown;
    }
    return String(value);
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

// Each function warms up on short strings, so that its loop is compiled, and then meets the cases below.
function check(name, f, warmUp) {
    let sum = 0;
    for (let i = 0; i < 1000; ++i) sum += call(f, warmUp(i)).length;
    return (...args) => console.log(name, sum, call(f, ...args));
}

const characters = iterable => {
    const seen = [];
    for (const character of iterable) seen.push(character);
    return seen;
};
const destructure = iterable => {
    const [a, , b] = iterable;
    return [a, b];
};
const shortString = i => "a\u{1F600}" + (i % 10) + "\uD800";
const stringOrArray = i => (i % 2 ? shortString(i) : [i, "x"]);

const loops = () => [
    check("characters", characters, shortString),
    check("destructure", destructure, shortString),
    check("mixed", characters, stringOrArray),
];
const run = (when, values) => {
    for (const loop of loops()) for (const value of values) loop(value);
    console.log("after", when);
};
const values = ["", "ab", "\uDC00\uD800\uDC00", new String("obj"), [1, 2, 3], 7, null, undefined];

run("warming up", values);

const iteratorMethod = String.prototype[Symbol.iterator];
const stringIteratorPrototype = Object.getPrototypeOf(""[Symbol.iterator]());
const next = stringIteratorPrototype.next;

String.prototype.unrelated = 1;
run("an unrelated property", values);
delete String.prototype.unrelated;

let count = 0;
String.prototype[Symbol.iterator] = function () {
    ++count;
    return iteratorMethod.call(this + "!");
};
run("replacing the iterator method", values);
console.log("calls", count);
// The realm stops watching %String.prototype%[@@iterator] and the next method of String iterators for good once one
// changes, also once it is restored, so the loops from here on call the methods: the parts below check what they see,
// not the String iterators that compiled code makes.
String.prototype[Symbol.iterator] = iteratorMethod;
run("restoring the iterator method", values);

Object.defineProperty(String.prototype, Symbol.iterator, {
    get() {
        ++count;
        return function* () {
            yield "getter";
        };
    },
    configurable: true,
});
run("an accessor", values);
console.log("calls", count);
Object.defineProperty(String.prototype, Symbol.iterator, {
    value: iteratorMethod,
    writable: true,
    configurable: true,
});
run("restoring the data property", values);

stringIteratorPrototype.next = function () {
    const step = next.call(this);
    if (!step.done) step.value = "<" + step.value + ">";
    return step;
};
run("replacing next", values);
delete stringIteratorPrototype.next;
run("deleting next", values);
stringIteratorPrototype.next = next;
run("restoring next", values);

delete String.prototype[Symbol.iterator];
run("deleting the iterator method", values);
String.prototype[Symbol.iterator] = iteratorMethod;
run("restoring the iterator method again", values);
