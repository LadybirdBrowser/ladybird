// The String and RegExp builtins that JIT code calls without a frame, and their steps that the builtins take without
// calling other builtins, throw the error of the builtins they stand for where too little stack is left, as the calls
// they leave out would: an InternalError for the stack limit. Each operation runs in the last few frames that fit before
// the limit, from starting points of several sizes, so that the limit falls inside it for some.
const s = "abcb-abcb";
const operations = [
    ["match", () => s.match(/b/g)],
    ["match non-global", () => s.match(/b/)],
    ["match string", () => s.match("b")],
    ["search", () => s.search(/c/)],
    ["search string", () => s.search("c")],
    ["@@search", () => /c/[Symbol.search](s)],
    ["replace", () => s.replace(/b/g, "x")],
    ["replace string", () => s.replace("b", "x")],
    ["replaceAll", () => s.replaceAll(/b/g, "x")],
    ["replaceAll string", () => s.replaceAll("b", "$&")],
    ["split", () => s.split(/-/)],
    ["split string", () => s.split("-")],
    ["matchAll", () => s.matchAll(/b/g)],
    ["matchAll string", () => s.matchAll("b")],
    ["@@matchAll", () => /b/g[Symbol.matchAll](s)],
    ["next", () => s.matchAll(/b/g).next()],
    ["new RegExp", () => new RegExp("a(b)c", "g")],
    ["RegExp", () => RegExp("a(b)c")],
    ["padStart", () => s.padStart(20, "-")],
    ["localeCompare", () => s.localeCompare("abcc")],
    ["Symbol", () => Symbol("x").toString()],
];
for (const [, operation] of operations) for (let i = 0; i < 200; ++i) operation();

// NB: Recording an outcome calls and allocates nothing, so that it cannot fail where too little stack is left: each
//     operation has a slot for each kind of outcome, in the order they are printed in.
const outcomeNames = ["InternalError", "other error", "returned"];
const seen = new Uint8Array(operations.length * outcomeNames.length);
// NB: Only the levels that have room to call runOperations() count, as the last ones may not have it.
let levelsToRunAt;
function runOperations() {
    --levelsToRunAt;
    for (let i = 0; i < operations.length; ++i) {
        try {
            operations[i][1]();
            seen[i * 3 + 2] = 1;
        } catch (e) {
            seen[i * 3 + (e.constructor === InternalError ? 0 : 1)] = 1;
        }
    }
}

function recurse() {
    try {
        recurse();
    } catch {}
    if (levelsToRunAt > 0)
        try {
            runOperations();
        } catch {}
}
function recurseThroughBuiltins() {
    try {
        [0].forEach(recurseThroughBuiltins);
    } catch {}
    if (levelsToRunAt > 0)
        try {
            runOperations();
        } catch {}
}

// NB: Starting from frames of other sizes ends the recursion at other distances from the limit.
for (let size = 0; size < 8; ++size) {
    const locals = Array.from({ length: size }, (_, i) => `let local${i} = recursion;`).join(" ");
    const start = Function("recursion", `${locals} recursion();`);
    for (const recursion of [recurse, recurseThroughBuiltins]) {
        levelsToRunAt = 3;
        start(recursion);
    }
}
for (let i = 0; i < operations.length; ++i) {
    const names = outcomeNames.filter((_, kind) => seen[i * 3 + kind]);
    console.log(operations[i][0], names.length !== 0 ? names.join(" ") : "had no outcome");
}
