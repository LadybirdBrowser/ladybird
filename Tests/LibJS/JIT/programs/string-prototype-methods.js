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

// A site keeps its fast path after a rare receiver.
function valueOfLoop(values) {
    let total = "";
    for (const value of values) total += value.valueOf();
    return total;
}
for (let i = 0; i < 200; ++i) valueOfLoop(["a", "b"]);
console.log("valueOf loop", valueOfLoop(["a", new String("B"), "c"]), valueOfLoop(["x", "y"]));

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
    "trimLeft",
    () => " v ".trimLeft(),
    () => "replaced"
);
replacing(
    "trimStart",
    () => " v ".trimLeft(),
    () => "replaced"
);
