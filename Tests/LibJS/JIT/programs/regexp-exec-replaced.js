// Replacing exec of RegExp.prototype stops the runtime helpers of the String and RegExp builtins that compiled code
// calls, which take the steps of the builtins without reading exec. Compiled code that takes the helpers meets the
// change, and its calls reach the new exec. This is a file of its own, as the change stops those helpers in the realm
// for good.

function attempt(f) {
    try {
        return JSON.stringify(f()) ?? "undefined";
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const indices = iterator => Array.from(iterator, match => match.index);

let calls = 0;
const original = RegExp.prototype.exec;
const change = () => {
    RegExp.prototype.exec = function (...args) {
        ++calls;
        return original.apply(this, args);
    };
};
const restore = () => {
    RegExp.prototype.exec = original;
};

// The sites of the helpers that compiled code calls.
const sites = [];

// replace, replaceAll and split of strings.
sites.push(
    ["replace", () => "abcb".replace(/b/g, "-")],
    ["replaceAll", () => "abcb".replaceAll(/b/g, "-")],
    ["split", () => "abcb".split(/b/)]
);

// The symbol methods of RegExp objects.
sites.push(
    ["@@match", () => /b/g[Symbol.match]("abcb")],
    ["@@search", () => /c/[Symbol.search]("abcb")],
    ["@@replace", () => /b/g[Symbol.replace]("abcb", "-")],
    ["@@split", () => /b/[Symbol.split]("abcb")]
);

// match and search of strings, also of string patterns.
sites.push(
    ["match", () => "abcb".match(/b/g)],
    ["match string", () => "abcb".match("b")],
    ["search", () => "abcb".search(/c/)],
    ["search string", () => "abcb".search("c")]
);

// matchAll of strings, also of string patterns, and of RegExp objects.
sites.push(
    ["matchAll", () => indices("abcb".matchAll(/b/g))],
    ["matchAll string", () => indices("abcb".matchAll("b"))],
    ["@@matchAll", () => indices(/b/g[Symbol.matchAll]("abcb"))]
);

// next of RegExp String iterators.
sites.push([
    "next",
    () => {
        const iterator = "abcb".matchAll(/b/g);
        return [iterator.next().value.index, iterator.next().value.index];
    },
]);

// Each site is compiled, and the helper it calls takes the steps of the builtin. Then the change comes, and each
// site meets it: its compiled code is discarded where it depended on what changed, or declines in the helper, or
// leaves the call, so that the call reaches the change. Where the JIT is on and compiled code does not exit at
// random, a line tells where that does not happen. Modes that invalidate code at random discard compiled code on
// purpose, and stop compiling a function after many discards: such sites are not judged.
const judged = jit.enabled && !jit.forcesExits;
function counts(f) {
    return [jit.isCompiled(f), jit.discardCount(f), jit.exitCount(f), jit.helperDeclineCount()];
}
const before = sites.map(([name, f]) => {
    jit.prepare(f);
    // Twice, so that the functions a site calls have feedback too.
    attempt(f);
    attempt(f);
    jit.compile(f);
    const [compiled, discards, exits, declines] = counts(f);
    const result = attempt(f);
    const after = counts(f);
    const live = after[0] && after[1] === discards && after[2] === exits && after[3] === declines;
    if (judged && (compiled || discards === 0) && after[1] === discards && !live)
        console.log(name, "took no runtime helper before the change");
    return [result, live, after[1]];
});
change();
sites.forEach(([name, f], i) => {
    const [result, live, discards] = before[i];
    const [, , exits, declines] = counts(f);
    const callsBefore = calls;
    const changed = attempt(f);
    const after = counts(f);
    if (judged && live && after[1] === discards && after[2] === exits && after[3] === declines)
        console.log(name, "took the runtime helper after the change");
    console.log([name, result, changed, "calls", calls - callsBefore].join(" "));
});
restore();
for (const [name, f] of sites) console.log([name, "restored", attempt(f)].join(" "));
