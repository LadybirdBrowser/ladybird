// Native getters that a keyed get site's property lookup cache saw: compiled code calls them where its probe finds
// them, like it does at named gets. They must check their receivers themselves, and a getter that is replaced or
// deleted, an accessor that is not made yet and a data property of the same name must all read as they do in the
// interpreter. Each section has a site of its own, and each receiver keeps its own count of outcomes, so that a read
// that gave the value of another receiver shows.

const log = [];

function tally(counts, outcome) {
    counts.set(outcome, (counts.get(outcome) ?? 0) + 1);
}
function outcomes(counts) {
    return [...counts].map(([outcome, count]) => outcome + " x" + count).join(", ");
}
function describe(value) {
    return typeof value === "object" && value !== null ? "object" : String(value);
}

function record(name, value, index) {
    const object = { [name]: value };
    object["f" + index] = index;
    return object;
}

// Runs `rounds` rounds of reads of `cases`, pairs of a name and [object, key], with `reader`, and logs the outcomes
// of each.
function run(title, reader, cases, rounds) {
    const counts = cases.map(() => new Map());
    for (let n = 0; n < rounds; ++n) {
        for (let index = 0; index < cases.length; ++index) {
            const [object, key] = cases[index][1];
            try {
                tally(counts[index], describe(reader(object, key)));
            } catch (error) {
                tally(counts[index], "threw " + error.constructor.name);
            }
        }
    }
    for (let index = 0; index < cases.length; ++index)
        log.push(title + ": " + cases[index][0] + " " + outcomes(counts[index]));
}

// Several native getters at one site, each with a value of its own, and data properties of the same names.
const buffer = new ArrayBuffer(16);
function readSizes(o, k) {
    return o[k];
}
run(
    "sizes",
    readSizes,
    [
        ["Map size", [new Map([[1, 1]]), "size"]],
        ["Set size", [new Set([1, 2, 3]), "size"]],
        ["ArrayBuffer byteLength", [buffer, "byteLength"]],
        ["record size", [record("size", 7, 0), "size"]],
    ],
    150
);
function readViews(o, k) {
    return o[k];
}
run(
    "views",
    readViews,
    [
        ["DataView byteOffset", [new DataView(buffer, 4), "byteOffset"]],
        ["Uint8Array length", [new Uint8Array(buffer, 2), "length"]],
        ["RegExp flags", [/a/gi, "flags"]],
        ["record flags", [record("flags", "m", 2), "flags"]],
    ],
    150
);

// The getter checks its receiver: an object that inherits from Map.prototype is no Map.
function readBrands(o, k) {
    return o[k];
}
run(
    "brand check",
    readBrands,
    [
        [
            "Map",
            [
                new Map([
                    [1, 1],
                    [2, 2],
                ]),
                "size",
            ],
        ],
        ["Map.prototype heir", [Object.create(Map.prototype), "size"]],
        ["Set", [new Set([1]), "size"]],
    ],
    150
);

// Strings and numbers have no size, and their probes do not reach the getters.
function readPrimitives(o, k) {
    return o[k];
}
run(
    "primitive",
    readPrimitives,
    [
        ["Map", [new Map(), "size"]],
        ["Set", [new Set([1, 2]), "size"]],
        ["string", ["text", "size"]],
        ["number", [5, "size"]],
    ],
    150
);

// Many shapes at one site, past what the site's cache holds.
function readMany(o, k) {
    return o[k];
}
const many = [["Map", [new Map([[1, 1]]), "size"]]];
for (let i = 0; i < 12; ++i) many.push(["record " + i, [record("size", 100 + i, i), "size"]]);
many.push(["Set", [new Set([1, 2]), "size"]]);
run("megamorphic", readMany, many, 100);

// A replaced getter is called, not the one the cache saw; a deleted getter leaves the Map without a size.
function readChanging(o, k) {
    return o[k];
}
const sized = [
    ["Map", [new Map([[1, 1]]), "size"]],
    ["Set", [new Set([1, 2, 3]), "size"]],
    ["record", [record("size", 9, 0), "size"]],
];
run("before", readChanging, sized, 150);
const original = Object.getOwnPropertyDescriptor(Map.prototype, "size");
Object.defineProperty(Map.prototype, "size", {
    get() {
        return -100;
    },
    configurable: true,
});
run("replaced", readChanging, sized, 60);
delete Map.prototype.size;
run("deleted", readChanging, sized, 60);
Object.defineProperty(Map.prototype, "size", original);
run("restored", readChanging, sized, 60);

// Getters that nothing read before: the accessor makes its function on first use.
function readDescriptions(o, k) {
    return o[k];
}
run(
    "not made yet",
    readDescriptions,
    [
        ["first", [Object(Symbol("first")), "description"]],
        ["second", [Object(Symbol("second")), "description"]],
        ["record", [record("description", "third", 0), "description"]],
    ],
    150
);

// Reads in an inlined callee, whose frames the getter's frame links to, also where the getter throws.
function readInner(o, k) {
    return o[k];
}
function readOuter(o, k) {
    return readInner(o, k);
}
run(
    "inlined",
    readOuter,
    [
        ["Map", [new Map([[1, 1]]), "size"]],
        ["Set", [new Set([1, 2, 3, 4]), "size"]],
        ["Map.prototype heir", [Object.create(Map.prototype), "size"]],
        ["record", [record("size", 5, 0), "size"]],
    ],
    200
);

for (const line of log) print(line);
