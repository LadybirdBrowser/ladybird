// The fast paths of String.prototype.match, matchAll, search, replace, replaceAll and split, and of the symbol methods
// of RegExp.prototype, hand over to the steps of the builtin wherever they cannot finish without running code. What
// that code sees of the stack, and what the calls leave behind, must be what the steps alone give, in every tier.

function show(value) {
    if (value === null || typeof value !== "object")
        return typeof value === "string" ? JSON.stringify(value) : String(value);
    if (typeof value.next === "function") return "iterator:" + show([...value]);
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]" + (value.index ?? "");
    return String(value);
}

// The names of the functions on the stack below the hook, up to the function that started the call. Builtins show as
// <unknown>, anonymous functions as their location, which this leaves out.
function stackNames(stack) {
    const names = [];
    for (const line of stack.split("\n").slice(1)) {
        const name = line.trim().split(" ")[1];
        if (name === "observe") break;
        names.push(name.includes("/") ? "<anonymous>" : name);
    }
    return names.join("<");
}

// NB: The interpreter has a frame for Function.prototype.call where compiled code calls the function directly, so the
//     stacks of calls thru it differ between tiers. For those the hook only counts.
let seen = [];
let countOnly = false;
function sloppyHook() {
    if (countOnly) {
        seen.push("ran");
        return;
    }
    const captured = {};
    Error.captureStackTrace(captured);
    const caller = sloppyHook.caller;
    seen.push(
        stackNames(new Error().stack) +
            " caller:" +
            (caller === null ? "null" : typeof caller) +
            " captured:" +
            stackNames(captured.stack)
    );
}

const lastIndexHook = {
    valueOf() {
        sloppyHook();
        return 0;
    },
};

class SubRegExp extends RegExp {}

// Receivers that the fast paths do not take, each made fresh for every call.
const declines = {
    plain: () => /(b)(c)?/g,
    sticky: () => /(b)/y,
    shape: () => {
        const re = /(b)(c)?/g;
        re.tag = 1;
        return re;
    },
    ownExec: () => {
        const re = /(b)(c)?/g;
        re.exec = function (s) {
            sloppyHook();
            return RegExp.prototype.exec.call(this, s);
        };
        return re;
    },
    lastIndexObject: () => {
        const re = /(b)(c)?/g;
        re.lastIndex = lastIndexHook;
        return re;
    },
    lastIndexObjectNonGlobal: () => {
        const re = /(b)(c)?/;
        re.lastIndex = lastIndexHook;
        return re;
    },
    lastIndexString: () => {
        const re = /(b)(c)?/;
        re.lastIndex = "1";
        return re;
    },
    subclass: () => new SubRegExp("(b)(c)?", "g"),
    regexpString: () => "(b)",
};

const methods = {
    match: (re, s) => s.match(re),
    matchAll: (re, s) => s.matchAll(re),
    search: (re, s) => s.search(re),
    replace: (re, s) => s.replace(re, "x"),
    replaceDollar: (re, s) => s.replace(re, "[$1|$`]"),
    replaceAll: (re, s) => s.replaceAll(re, "x"),
    split: (re, s) => s.split(re),
    callMatch: (re, s) => String.prototype.match.call(s, re),
    callSearch: (re, s) => String.prototype.search.call(s, re),
    symbolMatch: (re, s) => RegExp.prototype[Symbol.match].call(re, s),
    symbolMatchAll: (re, s) => re[Symbol.matchAll](s),
    symbolSearch: (re, s) => RegExp.prototype[Symbol.search].call(re, s),
    symbolReplace: (re, s) => re[Symbol.replace](s, "x"),
    symbolSplit: (re, s) => re[Symbol.split](s),
};

function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function observe(method, re, s) {
    seen = [];
    countOnly = method.toString().includes(".call(");
    const result = attempt(() => method(re, s));
    const lastIndex = typeof re === "object" ? show(re.lastIndex) : "-";
    return `${result} lastIndex:${lastIndex} $1:${RegExp.$1} lastMatch:${RegExp.lastMatch} seen:${seen.join(";")}`;
}

for (const [methodName, method] of Object.entries(methods)) {
    // NB: The warm-up gets the method compiled with the fast path in place, before the receivers that it declines.
    for (let i = 0; i < 300; ++i) observe(method, /(b)(c)?/g, "abcb");
    for (const [declineName, makeReceiver] of Object.entries(declines)) {
        if (typeof makeReceiver() === "string" && methodName.startsWith("symbol")) continue;
        console.log(methodName, declineName, observe(method, makeReceiver(), "abcb"));
    }
}

// A changed %RegExp.prototype% turns every fast path off for the rest of the program. The change meets compiled code
// of each method. Where the JIT is on and compiled code does not exit at random, a line tells where a method is not
// compiled then. Modes that invalidate code at random stop compiling a function after many discards: such methods are
// not judged.
for (const [methodName, method] of Object.entries(methods)) {
    jit.compile(method);
    if (jit.enabled && !jit.forcesExits && !jit.isCompiled(method) && jit.discardCount(method) === 0)
        console.log(methodName, "is not compiled before the change");
}
const builtinExec = RegExp.prototype.exec;
RegExp.prototype.exec = function (s) {
    sloppyHook();
    return builtinExec.call(this, s);
};
for (const [methodName, method] of Object.entries(methods)) {
    for (let i = 0; i < 300; ++i) observe(method, /(b)(c)?/g, "abcb");
    console.log(methodName, "wrappedExec", observe(method, /(b)(c)?/g, "abcb"));
}
