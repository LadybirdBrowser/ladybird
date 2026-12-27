// Calls from inlined functions of callees that run in the interpreter: too large to inline, and never compiled where
// the shell can say so. The frames of the inlined callers must not be missing for anything that looks at them.

const padding = Array.from({ length: 150 }, (_, i) => `x = (x * ${i + 3}) ^ ${i};`).join(" ");
function interpreted(parameters, body, prefix = "") {
    const f = new Function(
        `return ${prefix}function callee(${parameters}) { if (x === -1) { ${padding} } ${body} };`
    )();
    if (typeof jit !== "undefined") jit.neverCompile(f);
    return f;
}

const returns = interpreted("x", "return x + 1;");
const returnsNothing = interpreted("x", "x++;");
const throwsSometimes = interpreted("x", "if (x % 7 === 0) throw new RangeError('x' + x); return x;");
const readsStack = interpreted(
    "x",
    "return new Error('e').stack.split('\\n').slice(0, 4).join().replace(/[^a-zA-Z]+/g, ' ');"
);
const readsArguments = interpreted("x", "return callee.caller === null ? 0 : callee.caller.arguments.length;");
const loops = interpreted("x", "let s = 0; for (let i = 0; i < 40; i++) s += i ^ x; return s;");
const catches = interpreted("x", "try { if (x & 1) null.y; return x; } catch (e) { return -x; } finally { x = 0; }");
const allocates = interpreted("x", "let a = []; for (let i = 0; i < 20; i++) a.push({ i, x }); return a[x % 20].i;");
const Constructs = interpreted("x", "this.x = x;");
const isAsync = interpreted("x", "if (x & 1) await null; return x;", "async ");

function caller(f, x) {
    const kept = { x, y: x + 0.5 };
    const result = f(x);
    return [result, kept.x, kept.y];
}
function outerCaller(f, x) {
    const before = x * 3;
    const result = caller(f, x);
    result.push(before);
    return result;
}
function catchingCaller(f, x) {
    const kept = { x };
    try {
        return f(x) + kept.x;
    } catch (e) {
        return e.message + kept.x;
    }
}
function constructingCaller(x) {
    const object = new Constructs(x);
    return object.x + x;
}
function makeRoot(call) {
    return new Function(
        "call",
        "callee",
        "n",
        `
        let last;
        const seen = [];
        for (let i = 0; i < n; i++) {
            try { last = call(callee, i); } catch (e) { last = "root:" + e.message; }
            if (i % 97 === 0 || i > n - 9) seen.push(String(last));
        }
        return seen.join("|");`
    ).bind(null, call);
}

for (const [name, callee] of Object.entries({
    returns,
    returnsNothing,
    throwsSometimes,
    readsStack,
    readsArguments,
    loops,
    catches,
    allocates,
})) {
    for (const call of [caller, outerCaller, catchingCaller]) {
        const root = makeRoot(call);
        root(callee, 400);
        console.log(name, call.name, root(callee, 1500));
    }
}
const root = makeRoot((_, x) => constructingCaller(x));
root(null, 400);
console.log("construct", root(null, 1500));

const promises = [];
const asyncRoot = makeRoot((f, x) => {
    const kept = { x };
    const promise = caller(f, x);
    if (x > 1480) promises.push(promise[0].then(value => value + kept.x));
    return promise[1];
});
asyncRoot(isAsync, 400);
console.log("async", asyncRoot(isAsync, 1500));
Promise.all(promises).then(values => console.log("resolved", values.join()));
