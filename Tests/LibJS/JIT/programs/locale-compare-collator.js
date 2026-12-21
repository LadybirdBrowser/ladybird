// The first comparison of a realm that needs its default collator makes it, which runs the Intl.Collator constructor
// and changes shapes: the realm's empty object shape gets a prototype transition, and %Intl.Collator.prototype% gets a
// prototype shape. Compiled code whose comparisons only met ASCII strings so far must make it the way the builtin does,
// and the code around the comparison must see the new shapes.

const names = ["delta", "alpha", "charlie", "bravo"];
const probe = { value: 1 };

function compareAll(list) {
    let total = 0;
    for (const name of list) {
        const before = probe.value;
        const record = {};
        record.name = name;
        record.order = name.localeCompare(list[0]);
        total += record.order + probe.value - before;
        probe.value = record.name.length;
    }
    return total;
}

for (let i = 0; i < 2000; ++i) compareAll(names);
console.log("ascii", compareAll(names));
console.log("first collation", compareAll(["\u00e9t\u00e9", "ete", "\u00e9t\u00e9", "f"]));
console.log("after", compareAll(names));
console.log("sorted", ["\u00e9", "e", "f", "\u00e8", "d"].sort((a, b) => a.localeCompare(b)).join());
const object = {};
object.x = 1;
console.log(
    "shapes",
    Object.getPrototypeOf(object) === Object.prototype,
    Object.getPrototypeOf(Intl.Collator.prototype) === Object.prototype,
    typeof new Intl.Collator().compare,
    Object.keys(object).join()
);
