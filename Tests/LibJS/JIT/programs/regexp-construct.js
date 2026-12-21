// Compiled code makes RegExp objects of string patterns with `new RegExp` through a runtime helper. The objects must be
// the interpreter's for every pattern and flags, also where the constructor throws or runs code.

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

function show(f) {
    try {
        const r = f();
        return [
            r.source,
            r.flags,
            r.lastIndex,
            Object.getPrototypeOf(r) === RegExp.prototype,
            r.test("aBc\n"),
            RegExp.lastMatch,
        ].join("|");
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const patterns = ["b", "", "(?<x>b)", "[", "\\", "/", "\n", "\u{1F600}", "\\u{1F600}", "a|b"];
const flags = [undefined, "", "g", "i", "dgimsuy", "v", "uv", "gg", "x", 42, null, { toString: () => "i" }];
const make = (p, f) => new RegExp(p, f);
const makeOne = p => new RegExp(p);
for (let i = 0; i < 2000; ++i) {
    make("b", i % 2 ? "g" : undefined);
    makeOne("b");
}
const results = [];
for (const p of patterns) {
    results.push(show(() => makeOne(p)));
    for (const f of flags) results.push(show(() => make(p, f)));
}
for (const p of [/b/g, 42, undefined, null, { toString: () => "x" }, { [Symbol.match]: true, source: "s", flags: "m" }])
    results.push(
        show(() => make(p)),
        show(() => make(p, "y"))
    );
// NB: Each result has a line of its own: the js shell cuts printed strings after 1024 code units.
for (const result of results) console.log(result);

// The string patterns and flags that the runtime helper makes RegExp objects of.
const validPatterns = ["b", "", "(?<x>b)", "/", "\n", "\u{1F600}", "\\u{1F600}", "a|b"];
const validFlags = [undefined, "", "g", "i", "dgimsuy", "v"];
expectFastPaths("new RegExp(pattern, flags)", make, () => validPatterns.flatMap(p => validFlags.map(f => [p, f])));
expectFastPaths("new RegExp(pattern)", makeOne, () => validPatterns.map(p => [p]));

// The objects are new each time, with legacy features.
const a = makeOne("c");
const b = makeOne("c");
console.log(a === b, a.compile("d").source, b.source);

// A subclass is its own NewTarget, and constructs of other callees take the generic path.
class SubRegExp extends RegExp {}
const construct = (C, p) => new C(p);
for (let i = 0; i < 2000; ++i) construct(RegExp, "b");
console.log(
    construct(SubRegExp, "s") instanceof SubRegExp,
    show(() => construct(SubRegExp, "s")),
    show(() => construct(RegExp, "r"))
);

// Calling RegExp with a string pattern makes the RegExp object that constructing it makes. A RegExp pattern without
// flags whose constructor is RegExp is the result itself.
const call = (p, f) => RegExp(p, f);
const callOne = p => RegExp(p);
for (let i = 0; i < 2000; ++i) {
    call("b", i % 2 ? "g" : undefined);
    callOne("b");
}
const calls = [];
for (const p of patterns) {
    calls.push(show(() => callOne(p)));
    for (const f of flags) calls.push(show(() => call(p, f)));
}
const r = /q/g;
const s = /s/;
s.constructor = Object;
calls.push(
    callOne(r) === r,
    call(r, undefined) === r,
    call(r, "y") === r,
    callOne(s) === s,
    show(() => callOne(s))
);
calls.push(
    show(() => call(42)),
    show(() => call(undefined, "g")),
    show(() => RegExp("t", "g", "extra"))
);
for (const result of calls) console.log(result);
expectFastPaths("RegExp(pattern, flags)", call, () => validPatterns.flatMap(p => validFlags.map(f => [p, f])));
expectFastPaths("RegExp(pattern)", callOne, () => validPatterns.map(p => [p]));
