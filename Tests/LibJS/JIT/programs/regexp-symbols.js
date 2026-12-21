// Compiled code calls RegExp.prototype[@@match], [@@search], [@@replace] and [@@split], and String.prototype.match and
// search, through runtime helpers that take the steps of the builtins where they run no code. Their results, and the
// lastIndex values they leave, must be the interpreter's for every receiver.

function show(value) {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]" + (value.index ?? "");
    return typeof value === "string" ? JSON.stringify(value) : String(value);
}

function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

class SubRegExp extends RegExp {}
function receivers() {
    const withExec = /b/g;
    withExec.exec = function (s) {
        return RegExp.prototype.exec.call(this, s);
    };
    const lastIndexObject = /b/y;
    lastIndexObject.lastIndex = {
        valueOf() {
            return 1;
        },
    };
    const lastIndexed = /b/g;
    lastIndexed.lastIndex = 2;
    const stickyAt = /b/y;
    stickyAt.lastIndex = 1;
    return [
        /b/,
        /b/g,
        /(b)(c)?/g,
        /x/,
        /x/g,
        /b/y,
        stickyAt,
        /b/iu,
        /\u{1F600}/gu,
        /(?:)/g,
        /b/dg,
        new SubRegExp("b", "g"),
        withExec,
        lastIndexObject,
        lastIndexed,
        RegExp.prototype,
        {},
    ];
}
const inputs = ["", "abcb", "😀b😀", "bbb", "\ud83d\ud83db\ude00"];

// NB: Each result has a line of its own: the js shell cuts printed strings after 1024 code units.
function check(name, f) {
    let warm = "";
    for (let i = 0; i < 2000; ++i) warm = attempt(() => f(/b/g, inputs[i % inputs.length]));
    const results = [];
    for (const input of inputs) {
        for (const r of receivers()) {
            results.push(attempt(() => f(r, input)) + "@" + attempt(() => r.lastIndex));
        }
    }
    console.log(name, warm);
    for (const result of results) console.log(name, result);
}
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

// The receivers that the helpers take the steps of the builtins for: split for all but sticky ones, and a global match
// for all but unicode and sticky ones.
const fastRegExps = () => [/b/, /b/g, /(b)(c)?/g, /x/, /x/g, /b/iu, /\u{1F600}/gu, /(?:)/g, /(?:)/gu, /b/dg, /b/y];
const fastReceivers = {
    match: () => fastRegExps().filter(r => !r.global || !r.unicode),
    search: fastRegExps,
    replace: fastRegExps,
    split: () => fastRegExps().slice(0, -1),
};
const withInputs = receivers => receivers.flatMap(r => inputs.map(input => [r, input]));

const symbolMatch = (r, s) => RegExp.prototype[Symbol.match].call(r, s);
check("@@match", symbolMatch);
expectFastPaths("@@match", symbolMatch, () => withInputs(fastReceivers.match()));
const symbolSearch = (r, s) => RegExp.prototype[Symbol.search].call(r, s);
check("@@search", symbolSearch);
expectFastPaths("@@search", symbolSearch, () => withInputs(fastReceivers.search()));
const symbolReplace = (r, s) => RegExp.prototype[Symbol.replace].call(r, s, "<>");
check("@@replace", symbolReplace);
expectFastPaths("@@replace", symbolReplace, () => withInputs(fastReceivers.replace()));
const symbolReplaceSubstitution = (r, s) => RegExp.prototype[Symbol.replace].call(r, s, "<$&>");
check("@@replace substitution", symbolReplaceSubstitution);
const symbolSplit = (r, s) => RegExp.prototype[Symbol.split].call(r, s);
check("@@split", symbolSplit);
expectFastPaths("@@split", symbolSplit, () => withInputs(fastReceivers.split()));
const symbolSplitLimit = (r, s) => RegExp.prototype[Symbol.split].call(r, s, 2);
check("@@split limit", symbolSplitLimit);
expectFastPaths("@@split limit", symbolSplitLimit, () => withInputs(fastReceivers.split()));
check("@@split limit object", (r, s) =>
    RegExp.prototype[Symbol.split].call(r, s, {
        valueOf() {
            return 1;
        },
    })
);

check("method call", (r, s) => (r instanceof RegExp ? r[Symbol.search](s) : -2));

// The builtins update the legacy static properties.
{
    let result = "";
    for (let i = 0; i < 2000; ++i) {
        RegExp.prototype[Symbol.search].call(/(c)/, "abc" + (i % 3));
        result = RegExp.lastMatch + RegExp.$1 + RegExp.rightContext;
    }
    console.log("legacy", result);
}
