// Compiled code runs more methods of String.prototype inline or through runtime helpers for strings. Its results must
// be the interpreter's for every receiver and argument, and other receivers, other arguments, sites that saw several
// callees and replaced functions take the slow path.

const show = value =>
    typeof value === "string"
        ? JSON.stringify(value)
        : Array.isArray(value)
          ? "[" + value.map(show).join(",") + "]"
          : String(value);

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let conversions = 0;
const counted = {
    toString() {
        ++conversions;
        return "ob";
    },
};

const receivers = [
    "",
    "abc",
    " a b ",
    "\u00e9t\u00e9",
    "\ud83d\ude00x",
    new String("boxed"),
    42,
    true,
    null,
    undefined,
    counted,
    Symbol("s"),
];

// Where the JIT is on and compiled code does not exit at random, compiles `f`, calls it with each list of arguments
// that `makeArgumentLists()` makes, and prints the calls in which a runtime helper of a builtin declined. The calls
// before the compile and the compiled calls get arguments of their own, so that the compiled calls see the state that
// the first calls saw, such as iterators that are not done and lastIndex values that no match changed. Modes that
// invalidate code at random discard the code of `f` on purpose, and stop compiling it after many discards: the calls
// after a discard are not judged, nor are any where `f` was discarded before and does not compile.
function expectFastPaths(name, f, makeArgumentLists) {
    jit.prepare(f);
    for (const args of makeArgumentLists()) f(...args);
    jit.compile(f);
    const discards = jit.discardCount(f);
    const judged = jit.isCompiled(f) || discards === 0;
    const declined = [];
    for (const args of makeArgumentLists()) {
        const declines = jit.helperDeclineCount();
        const exits = jit.exitCount(f);
        f(...args);
        if (
            jit.enabled &&
            !jit.forcesExits &&
            judged &&
            jit.discardCount(f) === discards &&
            (!jit.isCompiled(f) || jit.exitCount(f) !== exits || jit.helperDeclineCount() !== declines)
        )
            declined.push(args.map(String).join(", "));
    }
    if (declined.length !== 0) console.log(name, "declined for", declined.join(" | "));
}

// Each function warms up with strings, so that it is compiled for them, and then meets every receiver.
function check(name, f, warmup = ["ab", "cd"]) {
    let result;
    for (let i = 0; i < 2000; ++i) result = f(warmup[i % warmup.length]);
    console.log(name, show(result), receivers.map(x => call(f, x)).join(" "), "conversions", conversions);
}

check("valueOf", s => s.valueOf());
check("toString", s => s.toString());
check("valueOf.call", s => String.prototype.valueOf.call(s));
check("valueOf with arguments", s => s.valueOf(1, 2));
check("valueOf or toString", s => (s.length & 1 ? s.valueOf() : s.toString()));

check("isWellFormed", s => s.isWellFormed());
check("toWellFormed", s => s.toWellFormed());
check("normalize", s => s.normalize());
check("normalize(NFD)", s => s.normalize("NFD"));
check("repeat", s => s.repeat(3));
check("iterator", s => s[Symbol.iterator]().next().value);
check("isWellFormed on surrogates", s => s.isWellFormed(), ["\ud800", "\ud800\udc00"]);
check("toWellFormed on surrogates", s => s.toWellFormed(), ["\udc00", "\ud800\udc00"]);

check("trimLeft", s => s.trimLeft(), [" ab", "cd "]);
check("trimRight", s => s.trimRight(), [" ab", "cd "]);
console.log(
    "aliases",
    String.prototype.trimLeft === String.prototype.trimStart,
    String.prototype.trimRight === String.prototype.trimEnd
);
check("concat()", s => s.concat());
check("concat(string)", s => s.concat("-x"));
check("concat(string, string)", s => s.concat("-", s));
check("concat(argument)", s => "a".concat(s));
check("concat(string, argument, string)", s => "a".concat("b", s, "c"));
check("concat of five", s => s.concat(s, s, s, s, s));
check("concat(counted, counted)", s => s.concat(counted, counted));
check("concat(number)", s => s.concat(1.5));
check("padStart(6, string)", s => s.padStart(6, "0"));
check("padEnd(6, string)", s => s.padEnd(6, "ab"));
check("padStart(6)", s => s.padStart(6));
check("padEnd(4, undefined)", s => s.padEnd(4, undefined));
check("padStart(6, empty)", s => s.padStart(6, ""));
check("padStart(argument)", s => "x".padStart(s));
check("padEnd(4, argument)", s => "x".padEnd(4, s));
const lengths = [-1, 0, 2, 5, 1.5, NaN, "4", null, 2147483647, counted];
console.log(
    "pad lengths",
    lengths.map(n => call(s => s.padStart(n, "*") + s.padEnd(n), "ab")).join(" "),
    "conversions",
    conversions
);
console.log(
    "padStart()",
    call(s => s.padStart(), "ab"),
    call(s => s.padEnd(), "ab")
);
check("localeCompare(string)", s => s.localeCompare("abc"));
check("localeCompare(argument)", s => "b".localeCompare(s));
check("localeCompare(argument, locale)", s => "\u00e4".localeCompare(s, "sv"));
check("localeCompare(argument, undefined, options)", s => "a".localeCompare(s, undefined, { sensitivity: "base" }));
const compared = ["", "a", "A", "b", "\u00e9", "e", "\u00e9t\u00e9", "ete", "a\u0000", "\ud83d\ude00", "abc", "abd"];
console.log("localeCompare pairs", compared.map(a => compared.map(b => a.localeCompare(b)).join(",")).join(" "));
check("toLocaleLowerCase()", s => s.toLocaleLowerCase());
check("toLocaleUpperCase()", s => s.toLocaleUpperCase());
check("toLocaleUpperCase(tr)", s => s.toLocaleUpperCase("tr"));
check("toLocaleLowerCase(undefined)", s => s.toLocaleLowerCase(undefined));
const cased = ["\u0130stanbul", "I\u0307", "stra\u00dfe", "\u039f\u0394\u039f\u03a3", "Dz\u01c5", "\ud801\udc00"];
console.log(
    "locale cases",
    cased.map(s => [s.toLocaleLowerCase(), s.toLocaleUpperCase(), s.toLocaleLowerCase("lt")].join("|")).join(" ")
);
check("replace(string, string)", s => s.replace("b", "[$&$$$`$'$1]"));
check("replace(argument, string)", s => "a-b-c".replace(s, "+"));
check("replace(string, argument)", s => "a-b-c".replace("-", s));
check("replace(regexp, argument)", s => "a-b-c".replace(/-/g, s));
check("replaceAll(string, argument)", s => "a-b-c".replaceAll("-", s));
check("replaceAll(regexp, argument)", s => "a-b-c".replaceAll(/-/g, s));
check("replace(empty, string)", s => s.replace("", "^"));
check("replaceAll(string, string)", s => s.replaceAll("b", "<$&>"));
check("replaceAll(empty, string)", s => s.replaceAll("", "."));
check("replaceAll(argument, string)", s => "a-b-a".replaceAll(s, "+"));
check("replace(string, function)", s => s.replace("b", (m, p) => m + p));
check("replace(regexp, string)", s => s.replace(/b/g, "B"));
check("replaceAll(string, counted)", s => s.replaceAll("b", counted));
check("replace(regexp, substitution)", s => s.replace(/(b)/, "[$1$&]"));
check("replace(sticky regexp, string)", s => s.replace(/a/y, "A"));
check("replaceAll(regexp, string)", s => s.replaceAll(/b/g, "B"));
check("replaceAll(non-global regexp, string)", s => call(() => s.replaceAll(/b/, "B")));
check("split(regexp)", s => s.split(/\s+/));
check("split(regexp, limit)", s => s.split(/(b)/, 2));
check("split(sticky regexp)", s => s.split(/b/y));
class SubRegExp extends RegExp {}
check("replace(subclass, string)", s => s.replace(new SubRegExp("b", "g"), "S"));
const withExec = /b/g;
withExec.exec = function (s) {
    return RegExp.prototype.exec.call(this, s);
};
check("replace(own exec, string)", s => s.replace(withExec, "E"));
const oddLastIndex = /b/;
oddLastIndex.lastIndex = counted;
check("replace(lastIndex object, string)", s => s.replace(oddLastIndex, "L"));
const custom = { [Symbol.replace]: (s, r) => "custom " + s + r, [Symbol.split]: s => ["custom", s] };
check("replace(custom, string)", s => s.replace(custom, "!"));
check("split(string)", s => s.split(" "));
check("split(empty)", s => s.split(""));
check("split(argument)", s => "a b c".split(s));
check("split(string, limit)", s => s.split("", 2));
check("split(custom)", s => s.split(custom));
check("split()", s => s.split());
const limits = [0, 1, 2, -1, 4294967297, 1.5, NaN, undefined, null, "1", counted];
console.log("split limits", limits.map(n => call(s => s.split(",", n), "a,b,c")).join(" "), "conversions", conversions);

// A site keeps its fast path after a rare receiver.
function valueOfLoop(values) {
    let total = "";
    for (const value of values) total += value.valueOf();
    return total;
}
for (let i = 0; i < 200; ++i) valueOfLoop(["a", "b"]);
console.log("valueOf loop", valueOfLoop(["a", new String("B"), "c"]), valueOfLoop(["x", "y"]));

// The sites of string receivers that runtime helpers take the steps of the builtins for.
const fastSites = [
    ["replace(string, string)", s => s.replace("b", "[$&$$$`$'$1]")],
    ["replace(empty, string)", s => s.replace("", "^")],
    ["replaceAll(string, string)", s => s.replaceAll("b", "<$&>")],
    ["replaceAll(empty, string)", s => s.replaceAll("", ".")],
    ["replace(regexp, string)", s => s.replace(/b/g, "B")],
    ["replace(sticky regexp, string)", s => s.replace(/a/y, "A")],
    ["replaceAll(regexp, string)", s => s.replaceAll(/b/g, "B")],
    ["split(regexp)", s => s.split(/\s+/)],
    ["split(regexp, limit)", s => s.split(/(b)/, 2)],
    ["split(string)", s => s.split(" ")],
    ["split(empty)", s => s.split("")],
    ["split(string, limit)", s => s.split("", 2)],
];
for (const [name, f] of fastSites)
    expectFastPaths(name, f, () => ["", "abc", " a b ", "\u00e9t\u00e9", "\ud83d\ude00x"].map(s => [s]));

// The helpers are called through Function.prototype.call too, with whatever `this` value and arguments such a site
// saw.
{
    const S = String.prototype;
    const steps = [
        ["replace", (t, a) => S.replace.call(t, a, "<$&>")],
        ["replace literal", (t, a) => S.replace.call(t, a, "+")],
        ["replaceAll", (t, a) => S.replaceAll.call(t, a, "+")],
        ["split", (t, a) => S.split.call(t, a)],
        ["match", (t, a) => S.match.call(t, a)],
        ["search", (t, a) => S.search.call(t, a)],
        ["matchAll", (t, a) => [...S.matchAll.call(t, a)].length],
        ["padStart", (t, a) => S.padStart.call(t, 6, a)],
        ["padEnd", (t, a) => S.padEnd.call(t, 6, a)],
        ["localeCompare", (t, a) => S.localeCompare.call(t, a)],
        ["toLocaleLowerCase", t => S.toLocaleLowerCase.call(t)],
        ["toLocaleUpperCase", t => S.toLocaleUpperCase.call(t)],
        ["no arguments", () => S.padStart.call()],
    ];
    const pairs = [
        ["abcb", "b"],
        ["abcb", /b/g],
        [5, 3],
        [new String("xbx"), "b"],
        [counted, "b"],
        [null, "b"],
        ["abcb", counted],
        ["abcb", undefined],
    ];
    // The pairs that runtime helpers take the steps of the builtins for, made anew for each use.
    const fastCalls = {
        replace: () => [["abcb", "b"]],
        "replace literal": () => [
            ["abcb", "b"],
            ["abcb", /b/g],
        ],
        replaceAll: () => [
            ["abcb", "b"],
            ["abcb", /b/g],
        ],
        split: () => [
            ["abcb", "b"],
            ["abcb", /b/g],
        ],
        match: () => [["abcb", /b/g]],
        search: () => [["abcb", /b/g]],
        matchAll: () => [["abcb", /b/g]],
    };
    for (const [name, step] of steps) {
        for (let i = 0; i < 2000; ++i) call(step, "abcb" + (i % 3), "b");
        console.log("call", name, pairs.map(([t, a]) => call(step, t, a)).join(" "), "conversions", conversions);
        if (fastCalls[name]) expectFastPaths("call " + name, step, fastCalls[name]);
    }
}

// Substitutions in the replacement of a string pattern can make a result too long, which the builtins throw for: the
// compiled calls take them for short strings, where none can be, and leave them to the builtins for long ones.
{
    const long = "a-".repeat(20000);
    function replaceAll(s, replacement) {
        try {
            return s.replaceAll("-", replacement).length;
        } catch (e) {
            return "threw " + e.constructor.name;
        }
    }
    let results;
    for (let i = 0; i < 50; ++i) {
        results = [
            replaceAll(long, "+"),
            replaceAll(long, "$&"),
            replaceAll(long, "<$$>"),
            replaceAll("a-b-", "$'$`"),
            "a-b".replace("-", "[$`|$&|$'|$1|$<x>]"),
        ];
    }
    console.log("long substitutions", results.join(" "));
}

// Replacing replace, replaceAll or split of String.prototype reaches compiled code that calls their runtime helpers:
// the compiled call leaves, or the code is discarded. Where the JIT is on and compiled code does not exit at random, a
// line tells where the compiled call goes on after the change.
for (const [name, f] of [
    ["replace", () => "v,w".replace(/,/g, "-")],
    ["replace string", () => "v,w".replace(",", "-")],
    ["replaceAll", () => "v,w".replaceAll(/,/g, "-")],
    ["replaceAll string", () => "v,w".replaceAll(",", "-")],
    ["split", () => "v,w".split(/,/)],
    ["split string", () => "v,w".split(",")],
]) {
    const method = name.split(" ")[0];
    const original = String.prototype[method];
    jit.prepare(f);
    f();
    f();
    jit.compile(f);
    const counts = () => [jit.isCompiled(f), jit.discardCount(f), jit.exitCount(f), jit.helperDeclineCount()];
    const [compiled, discards, exits, declines] = counts();
    const before = show(f());
    const after = counts();
    const live = after[0] && after[1] === discards && after[2] === exits && after[3] === declines;
    const judged = jit.enabled && !jit.forcesExits && (compiled || discards === 0) && after[1] === discards;
    if (judged && !live) console.log(name, "took no runtime helper before the change");
    String.prototype[method] = () => "replaced";
    const result = show(f());
    const changed = counts();
    if (judged && live && changed[0] && changed[1] === after[1] && changed[2] === after[2])
        console.log(name, "went on calling the runtime helper after the change");
    String.prototype[method] = original;
    console.log("replaced", name, before, result, show(f()));
}

// Replacing a builtin inside compiled code takes the slow path.
function replacing(name, f, replacement) {
    const original = String.prototype[name];
    let result = "";
    for (let i = 0; i < 2000; ++i) {
        if (i === 1500) String.prototype[name] = replacement;
        result = f(i);
    }
    String.prototype[name] = original;
    console.log("replaced", name, show(result));
}
replacing(
    "valueOf",
    () => "v".valueOf(),
    () => "replaced"
);
replacing(
    "concat",
    () => "v".concat("w"),
    () => "replaced"
);
replacing(
    "padStart",
    () => "v".padStart(3, "-"),
    () => "replaced"
);
replacing(
    "padEnd",
    () => "v".padEnd(3),
    () => "replaced"
);
replacing(
    "localeCompare",
    () => "v".localeCompare("w"),
    () => "replaced"
);
replacing(
    "toLocaleLowerCase",
    () => "V".toLocaleLowerCase(),
    () => "replaced"
);
replacing(
    "trimLeft",
    () => " v ".trimLeft(),
    () => "replaced"
);
replacing(
    "trimStart",
    () => " v ".trimLeft(),
    () => "replaced"
);

// A @@replace method of String.prototype is no method of string patterns, which are primitives, but one of String
// objects.
{
    String.prototype[Symbol.replace] = function (string, replacement) {
        return "user " + string + " " + replacement;
    };
    let result = "";
    for (let i = 0; i < 2000; ++i) result = "abc".replace("b", "x") + " " + "abc".replace(new String("b"), "y");
    delete String.prototype[Symbol.replace];
    console.log("String.prototype[@@replace]", result, "abc".replace(new String("b"), "z"));
}

function readCodeUnit(string, index) {
    return string.charCodeAt(index);
}
for (let i = 0; i < 1000; ++i) {
    const pattern = i & 1 ? "ab" : "雪\udc00";
    const repeated = pattern.repeat(2048);
    const rope = pattern.concat(repeated);
    if (readCodeUnit(repeated, i) !== pattern.charCodeAt(i % 2)) throw new Error("repetition");
    if (readCodeUnit(rope, i) !== pattern.charCodeAt(i % 2)) throw new Error("rope");
    if (readCodeUnit(rope, 4097) !== pattern.charCodeAt(1)) throw new Error("last");
}
console.log(readCodeUnit("", 0), readCodeUnit("a", -1), readCodeUnit("hello", 2));

function iterateCharacters(string) {
    let count = 0;
    for (const character of string) {
        count += character.length;
        if (character.charCodeAt(0) !== string.charCodeAt(count - character.length)) throw new Error("character");
    }
    return count;
}
for (const string of [
    "hello",
    "éÆ",
    "雪",
    "\ud800",
    "😃a\udc00é",
    "雪\ud83d😃\udc00\uffff".repeat(12),
    "a".repeat(2048),
]) {
    for (let i = 0; i < 100; ++i) {
        if (iterateCharacters(string) !== string.length) throw new Error("length");
    }
}

function readCharacter(string, index) {
    const expected = String.fromCharCode(string.charCodeAt(index));
    if (
        string.at(index - string.length) !== expected ||
        string[index] !== expected ||
        string.charAt(index) !== expected
    )
        throw new Error("character at index");
}
for (const string of ["\u0100\ud800\uffff\udfff😃éx", "Tokyo雪".repeat(256)]) {
    for (let i = 0; i < 2048; ++i) readCharacter(string, i % string.length);
}

// Character methods have fixed results out of bounds. A keyed load can
// instead see an inherited property, even after warming up on characters.
function outOfBounds(string, index) {
    return [string.charAt(index), string.charCodeAt(index), string.codePointAt(index), string.at(index), string[index]];
}
for (let i = 0; i < 5000; ++i) {
    const s = i & 1 ? "ab" : "😀";
    const index = [0, 1, -1, 2, -3, 0x7fffffff, -0x80000000][i % 7];
    const [character, unit, point, relative, property] = outOfBounds(s, index);
    if (index >= 0 && index < 2) {
        if (
            character !== s[index] ||
            relative !== character ||
            unit !== s.charCodeAt(index) ||
            point !== s.codePointAt(index) ||
            property !== character
        )
            throw new Error("in range");
    } else if (
        character !== "" ||
        !Number.isNaN(unit) ||
        point !== undefined ||
        relative !== (index === -1 ? s[1] : undefined) ||
        property !== undefined
    ) {
        throw new Error("out of range");
    }
}
String.prototype[2] = "inherited";
console.log(outOfBounds("ab", 2).join(":"));
delete String.prototype[2];

function initialCharacter(string) {
    return [
        string.at(),
        string.charAt(),
        string.charCodeAt(),
        string.codePointAt(),
        string.at(undefined),
        string.charAt(undefined),
        string.charCodeAt(undefined),
        string.codePointAt(undefined),
    ];
}
for (const string of ["hello", "é", "😃", "\ud800", ""]) {
    for (let i = 0; i < 1000; ++i) {
        const results = initialCharacter(string);
        for (let j = 0; j < 4; ++j) {
            if (!Object.is(results[j], results[j + 4])) throw new Error("default index");
        }
    }
    console.log(initialCharacter(string).join(":"));
}
function argumentCount(...args) {
    return args.length;
}
console.log(
    initialCharacter({
        at: argumentCount,
        charAt: argumentCount,
        charCodeAt: argumentCount,
        codePointAt: argumentCount,
    }).join(":")
);

function unchangedString(s) {
    return s.slice(0).substring().substr(0).padStart(0).padEnd(-1).repeat(1);
}
function emptyParts(s) {
    return s.slice(-1, -1) + s.substring(3, 3) + s.substr(2, 0) + s.repeat(0);
}
for (const s of ["", "abc", "😀", "長い".repeat(1024)]) {
    for (let i = 0; i < 1024; ++i) {
        if (unchangedString(s) !== s || emptyParts(s) !== "") throw new Error("string range");
    }
}
console.log(
    unchangedString({
        slice() {
            return "custom";
        },
    })
);
console.log(
    emptyParts({
        slice() {
            return "a";
        },
        substring() {
            return "b";
        },
        substr() {
            return "c";
        },
        repeat() {
            return "d";
        },
    })
);

function charactersAtPosition(string, position) {
    return [
        string.at(position),
        string.charAt(position),
        string.charCodeAt(position),
        string.codePointAt(position),
    ].join("/");
}
for (const index of [0, null, 2, undefined, -1, 1, 6, "1", { valueOf: () => 1 }]) {
    const expected = charactersAtPosition("😀abc", Number(index ?? 0));
    for (let i = 0; i < 128; ++i) {
        if (charactersAtPosition("😀abc", index) !== expected) throw new Error("index conversion");
    }
}

function singleUnitRanges(string) {
    return [
        string.slice(0, 1),
        string.slice(1, 2),
        string.slice(-2, -1),
        string.slice(-1),
        string.slice(-1, 0),
        string.substring(1, 0),
        string.substring(-2, 1),
        string.substring(1, 2),
        string.substr(0, 1),
        string.substr(-1),
        string.substr(-2, 1),
        string.substr(-1, 0),
    ];
}
for (const string of ["", "a", "ab", "😃", "a雪水", "é".repeat(4096)]) {
    const expected = [
        string.charAt(0),
        string.charAt(1),
        string.charAt(string.length - 2),
        string.charAt(string.length - 1),
        "",
        string.charAt(0),
        string.charAt(0),
        string.charAt(1),
        string.charAt(0),
        string.charAt(string.length - 1),
        string.charAt(Math.max(0, string.length - 2)),
        "",
    ];
    for (let i = 0; i < 256; ++i) {
        const parts = singleUnitRanges(string);
        for (let j = 0; j < parts.length; ++j) {
            if (parts[j] !== expected[j]) throw new Error("single unit at " + j);
        }
    }
}

function readCharacters(string, index) {
    return string.at(index) + string.charAt(index) + string[index];
}
for (const part of ["abc", "é", "雪", "😀"]) {
    for (let i = 0; i < 128; ++i) {
        const string = part.repeat(2048).slice(3, -2);
        const index = i & 31;
        const expected = part[(index + 3) % part.length];
        if (readCharacters(string, index) !== expected.repeat(3)) throw new Error("deferred characters");
    }
}

function nextCharacter(iterator) {
    return iterator.next().value;
}
function nextCharacterAndResult(iterator) {
    const result = iterator.next();
    return [result.value, result];
}
for (let i = 0; i < 1024; ++i) {
    const iterator = "aé雪😃"[Symbol.iterator]();
    if (nextCharacter(iterator) !== "a" || nextCharacter(iterator) !== "é") throw new Error("step");
    const [character, result] = nextCharacterAndResult(iterator);
    if (character !== "雪" || result.value !== character || result.done) throw new Error("result");
    if (nextCharacter(iterator) !== "😃") throw new Error("pair");
}
const exhausted = ""[Symbol.iterator]();
console.log(nextCharacter(exhausted), nextCharacter(exhausted));
let calls = 0;
console.log(
    nextCharacter({
        next() {
            return {
                get value() {
                    return ++calls;
                },
            };
        },
    }),
    calls
);
try {
    nextCharacter({ next: exhausted.next });
} catch (error) {
    console.log(error.name);
}

function readAfterFlattening(string) {
    const low = string.charCodeAt(1);
    const unit = string.charCodeAt(2);
    return low === 0xde03 && unit === 97 && string.codePointAt(0) === 0x1f603;
}
for (let i = 0; i < 256; ++i) {
    if (!readAfterFlattening("😃a".repeat(512))) throw new Error("pair after flattening");
}

function readPossiblySplitPair(text, start, end) {
    const part = text.slice(start, end);
    return part.codePointAt(42);
}
const pairText = "ab".repeat(26) + "😃" + "z".repeat(60);
if (pairText.indexOf("😃z", 1) !== 52) throw new Error("flat input");
for (let i = 0; i < 512; ++i) {
    if (readPossiblySplitPair(pairText, 10, i & 1 ? 53 : 54) !== (i & 1 ? 0xd83d : 0x1f603))
        throw new Error("code point crossing substring boundary");
}

function stringRanges(string, start, end, size) {
    return [string.slice(start, end), string.substring(start, end), string.substr(start, size)];
}

const viewAlphabet = "aBcd0123雪😃";
const viewInput = viewAlphabet.repeat(32);
if (viewInput.indexOf("absent", 1) !== -1) throw new Error("flat range input");
const savedRanges = [];
for (let i = 0; i < 512; ++i) {
    const start = i % 17;
    const size = 32 + (i % 128);
    const ranges = stringRanges(viewInput, start, start + size, size);
    const [slice, substring, substr] = ranges;
    if (
        slice.length !== size ||
        slice !== substring ||
        slice !== substr ||
        slice.charAt(0) !== viewInput.charAt(start) ||
        slice.charAt(size - 1) !== viewInput.charAt(start + size - 1)
    )
        throw new Error("substring storage");
    savedRanges.push(slice);
}
for (const part of savedRanges) {
    if (!viewInput.includes(part)) throw new Error("lost substring source");
}
const [clipped, swapped, suffix] = stringRanges(viewInput, 100, 5, 2147483647);
if (clipped !== "" || swapped !== viewInput.slice(5, 100) || suffix !== viewInput.slice(100))
    throw new Error("range bounds");
const [negativeSlice, negativeSubstring, negativeSubstr] = stringRanges(viewInput, -60, -8, 52);
if (negativeSlice !== negativeSubstr || negativeSubstring !== "") throw new Error("negative range");

function characterUnit(s, i) {
    return s.charAt(i).charCodeAt(0);
}
function relativeUnit(s, i) {
    return s.at(i).codePointAt();
}
function keyedUnit(s, i) {
    return s[i].charCodeAt(0);
}
function characterAndUnit(s, i) {
    const character = s.charAt(i);
    const unit = character.charCodeAt(0);
    return [character, unit];
}
for (let i = 0; i < 512; ++i) {
    const position = i & 3;
    const input = "a雪😃";
    const unit = input.charCodeAt(position);
    if (
        characterUnit(input, position) !== unit ||
        relativeUnit(input, position - 4) !== unit ||
        keyedUnit(input, position) !== unit
    )
        throw new Error("read back a code unit");
    const [character, value] = characterAndUnit(input, position);
    if (character !== input[position] || value !== unit) throw new Error("retained character");
}
let indexConversions = 0;
const characterIndex = {
    valueOf() {
        ++indexConversions;
        return 1;
    },
};
if (characterUnit("aB", characterIndex) !== 66 || indexConversions !== 1) throw new Error("character index conversion");
if (!Number.isNaN(characterUnit("a", 1))) throw new Error("empty character");
let missing = false;
try {
    relativeUnit("a", -2);
} catch (error) {
    missing = error instanceof TypeError;
}
if (!missing) throw new Error("undefined character");
String.prototype[3] = "雪";
try {
    if (keyedUnit("a", 3) !== 0x96ea) throw new Error("inherited character");
} finally {
    delete String.prototype[3];
}
const savedCodeUnitMethod = String.prototype.charCodeAt;
try {
    String.prototype.charCodeAt = function (index) {
        return this == "雪" && index === 0 ? -1 : -2;
    };
    if (characterUnit("a雪", 1) !== -1 || keyedUnit("ab", 1) !== -2) throw new Error("replaced charCodeAt");
} finally {
    String.prototype.charCodeAt = savedCodeUnitMethod;
}

function firstAndRest(string) {
    const [first, , ...rest] = string;
    return [first, rest.join("|")];
}
function firstThenClose(string, action) {
    for (const first of string) {
        action(first);
        break;
    }
}
const iteratorPrototype = Object.getPrototypeOf(""[Symbol.iterator]());
const doNothing = () => {};
for (let i = 0; i < 512; ++i) {
    const [first, rest] = firstAndRest(i & 1 ? "x😃yz" : "x\udfffyz");
    if (first !== "x" || rest !== "y|z") throw new Error("string iterator destructuring");
    firstThenClose("abc", doNothing);
}
let closedIterator;
try {
    firstThenClose("😃xy", () => {
        iteratorPrototype.return = function () {
            closedIterator = this;
            return {};
        };
    });
} finally {
    delete iteratorPrototype.return;
}
if (closedIterator.next().value !== "x" || closedIterator.next().value !== "y") throw new Error("iterator close index");

function lengthAfterStrings(value) {
    return value.length + 1;
}
let lengthReads = 0;
const customizedLength = {
    get length() {
        ++lengthReads;
        return 6;
    },
};
for (let i = 0; i < 512; ++i) {
    if (lengthAfterStrings(i & 1 ? "雪😀" : "abc") !== 4) throw new Error("string length");
}
if (lengthAfterStrings(customizedLength) !== 7 || lengthReads !== 1) throw new Error("observable length");
if (lengthAfterStrings([0]) !== 2 || lengthAfterStrings(new String("😀")) !== 3) throw new Error("object length");
if (lengthAfterStrings("xy") !== 3) throw new Error("string length after objects");

function bySymbol(text, key) {
    return text[key]();
}
for (let i = 0; i < 512; ++i) {
    if (bySymbol("abc", Symbol.iterator).next().value !== "a") throw new Error("builtin string iterator");
}
const otherSymbol = Symbol("iterator");
const savedStringIterator = String.prototype[Symbol.iterator];
try {
    String.prototype[otherSymbol] = () => 42;
    if (bySymbol("abc", otherSymbol) !== 42) throw new Error("other symbol");
    let getterCalls = 0;
    const source = {
        get [Symbol.iterator]() {
            ++getterCalls;
            return () => 123;
        },
    };
    if (bySymbol(source, Symbol.iterator) !== 123 || getterCalls !== 1) throw new Error("other receiver");
    String.prototype[Symbol.iterator] = () => 456;
    if (bySymbol("abc", Symbol.iterator) !== 456) throw new Error("changed symbol method");
} finally {
    String.prototype[Symbol.iterator] = savedStringIterator;
    delete String.prototype[otherSymbol];
}
