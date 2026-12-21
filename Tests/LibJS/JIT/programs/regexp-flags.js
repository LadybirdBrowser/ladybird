// Compiled code reads the flags of RegExp objects through the runtime helpers of the flag getters of RegExp.prototype.
// Its results must be the interpreter's for every receiver, also where the flags change, the getter is replaced, or
// the receiver is no RegExp object.

const flags = ["hasIndices", "global", "ignoreCase", "multiline", "dotAll", "unicode", "unicodeSets", "sticky"];
const regexps = [/a/, /a/d, /a/g, /a/i, /a/m, /a/s, /a/u, /a/v, /a/y, /a/dgimsuy, new RegExp("a", "gv")];

function show(f) {
    try {
        return String(f());
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

// Each read warms up with RegExp objects, so that it is compiled for them, and then meets other receivers.
for (const flag of flags) {
    const read = new Function("r", `return r.${flag};`);
    for (let i = 0; i < 2000; ++i) read(regexps[i % regexps.length]);
    const getter = Object.getOwnPropertyDescriptor(RegExp.prototype, flag).get;
    const others = [
        RegExp.prototype,
        Object.create(RegExp.prototype),
        Object.create(/a/g),
        {},
        1,
        "s",
        null,
        undefined,
    ];
    console.log(
        flag,
        regexps.map(r => show(() => read(r))).join(" "),
        others.map(r => show(() => read(r))).join(" "),
        others.map(r => show(() => getter.call(r))).join(" ")
    );
}

// A site keeps its fast path after a receiver it declines for.
function countGlobal(values) {
    let count = 0;
    for (const value of values) if (value.global) ++count;
    return count;
}
for (let i = 0; i < 200; ++i) countGlobal([/a/g, /b/]);
console.log("count", countGlobal([/a/g, RegExp.prototype, /c/g]), countGlobal([/a/g, /b/g]));

// compile() changes the flags of a RegExp object inside compiled code, also in a loop that reads them.
function recompiled(r) {
    let seen = "";
    for (let i = 0; i < 6; ++i) {
        seen += r.global ? "g" : "-";
        seen += r.sticky ? "y" : "-";
        if (i === 2) r.compile("b", "y");
        if (i === 4) r.compile("c", "g");
    }
    return seen;
}
for (let i = 0; i < 200; ++i) recompiled(/a/g);
console.log("compile", recompiled(/a/g));

// Replacing a getter inside compiled code reaches the new getter.
function readSticky(r) {
    return r.sticky;
}
let sticky = [];
for (let i = 0; i < 2000; ++i) {
    if (i === 1500) Object.defineProperty(RegExp.prototype, "sticky", { get: () => "replaced", configurable: true });
    sticky[i % 2] = readSticky(i % 2 ? /a/y : /a/);
}
console.log("replaced", sticky.join(" "));

// An own property shadows the getter.
function readGlobal(r) {
    return r.global;
}
for (let i = 0; i < 2000; ++i) readGlobal(/a/g);
const shadowed = /a/g;
Object.defineProperty(shadowed, "global", { value: "own" });
console.log("shadowed", readGlobal(shadowed), readGlobal(/a/));
