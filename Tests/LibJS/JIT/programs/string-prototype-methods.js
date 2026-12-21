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
