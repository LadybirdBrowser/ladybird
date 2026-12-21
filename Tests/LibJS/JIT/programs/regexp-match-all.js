// Compiled code calls RegExp.prototype[@@matchAll] and String.prototype.matchAll through runtime helpers that take the
// steps of the builtins where they run no code. The iterators they make must step as the interpreter's do, also where
// the RegExp object changes.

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

function show(value) {
    try {
        const iterator = value();
        const matches = [];
        for (const m of iterator) matches.push(m[0] + "@" + m.index + (m.length > 1 ? "(" + m.slice(1) + ")" : ""));
        return Object.prototype.toString.call(iterator) + ":" + matches.join(",");
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

class SubRegExp extends RegExp {}
function regexps() {
    const lastIndexed = /b/g;
    lastIndexed.lastIndex = 2;
    const oddLastIndex = /b/g;
    oddLastIndex.lastIndex = {
        valueOf() {
            return 3;
        },
    };
    const withExec = /b/g;
    withExec.exec = function (s) {
        return RegExp.prototype.exec.call(this, s);
    };
    return [
        /b/g,
        /b/,
        /(b)(c)?/g,
        /(?:)/g,
        /(?:)/gu,
        /\u{1F600}/gu,
        /B/gi,
        /b/gy,
        /b/dg,
        lastIndexed,
        oddLastIndex,
        withExec,
        new SubRegExp("b", "g"),
        RegExp.prototype,
        {},
        "b",
        "(",
        undefined,
    ];
}
const inputs = ["", "abcb", "\u{1F600}b\u{1F600}", "\ud83d\ud83db\ude00"];

// NB: Each result has a line of its own: the js shell cuts printed strings after 1024 code units.
function check(name, f) {
    let warm = "";
    for (let i = 0; i < 2000; ++i) warm = show(() => f(/b/g, inputs[i % inputs.length]));
    const results = [];
    for (const input of inputs) {
        for (const r of regexps()) {
            results.push(
                show(() => f(r, input)) + "@" + (typeof r === "object" && r !== null ? String(r.lastIndex) : "")
            );
        }
    }
    console.log(name, warm);
    for (const result of results) console.log(name, result);
}

const matchAll = (r, s) => s.matchAll(r);
const symbolMatchAll = (r, s) => RegExp.prototype[Symbol.matchAll].call(r, s);
check("@@matchAll", symbolMatchAll);
check("matchAll", matchAll);
const fastRegExps = () => [/b/g, /(b)(c)?/g, /(?:)/g, /(?:)/gu, /\u{1F600}/gu, /B/gi, /b/gy, /b/dg, /b/];
expectFastPaths("@@matchAll", symbolMatchAll, () => fastRegExps().flatMap(r => inputs.map(input => [r, input])));
expectFastPaths("matchAll", matchAll, () =>
    [...fastRegExps().slice(0, -1), "b", "(?:)"].flatMap(r => inputs.map(input => [r, input]))
);

// The matcher is a copy: stepping the iterator leaves the RegExp object as it was.
{
    const r = /a/g;
    r.lastIndex = 1;
    let result = "";
    for (let i = 0; i < 2000; ++i) {
        const iterator = "aaa".matchAll(r);
        iterator.next();
        result = r.lastIndex + " " + iterator.next().value.index;
    }
    console.log("copy", result);
}
