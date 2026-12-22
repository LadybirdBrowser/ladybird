// Native getters that a site's property lookup cache saw, at sites that also see other shapes: compiled code calls
// them where its probe finds them. They must check their receivers themselves, and a getter that is replaced or
// deleted, an accessor that is not made yet and a data property of the same name must all read as they do in the
// interpreter.

const log = [];

// Counts each outcome of a loop, so that the output shows every distinct result of every iteration and stays small.
function tally(counts, outcome) {
    counts.set(outcome, (counts.get(outcome) ?? 0) + 1);
}
function outcomes(counts) {
    return [...counts].map(([outcome, count]) => outcome + " x" + count).join(", ");
}

function readSize(o) {
    return o.size;
}
function readByteLength(o) {
    return o.byteLength;
}

function records(name, count) {
    const list = [];
    for (let i = 0; i < count; ++i) {
        const record = { [name]: i };
        record["f" + i] = i;
        list.push(record);
    }
    return list;
}

// Maps, Sets and records of many shapes at one site.
const sized = [new Map([[1, 1]]), new Set([1, 2, 3]), ...records("size", 12)];
let sizes = 0;
for (let n = 0; n < 200; ++n) for (const o of sized) sizes += readSize(o);
log.push("sizes " + sizes);

// The getter checks its receiver: an object that inherits from Map.prototype is no Map.
const brand = new Map();
for (let n = 0; n < 50; ++n) {
    try {
        tally(brand, String(readSize(n % 10 === 9 ? Object.create(Map.prototype) : sized[n % sized.length])));
    } catch (error) {
        tally(brand, "threw " + error.constructor.name);
    }
}
log.push("brand check " + outcomes(brand));

// Several native getters at one site.
const buffer = new ArrayBuffer(16);
const lengths = [buffer, new DataView(buffer, 4), new Uint8Array(buffer, 2), ...records("byteLength", 10)];
let byteLengths = 0;
for (let n = 0; n < 200; ++n) for (const o of lengths) byteLengths += readByteLength(o);
log.push("byte lengths " + byteLengths);

// Strings and numbers have no size.
const primitive = new Map();
for (let n = 0; n < 50; ++n) tally(primitive, String(readSize("text")) + "/" + String(readSize(n)));
log.push("primitive " + outcomes(primitive));

// A replaced getter is called, not the one the cache saw.
const original = Object.getOwnPropertyDescriptor(Map.prototype, "size");
Object.defineProperty(Map.prototype, "size", {
    get() {
        return -100;
    },
    configurable: true,
});
let replaced = 0;
for (let n = 0; n < 50; ++n) for (const o of sized) replaced += readSize(o);
log.push("replaced " + replaced);

// A deleted getter leaves the Map without a size.
delete Map.prototype.size;
const deleted = new Map();
for (let n = 0; n < 50; ++n) tally(deleted, String(readSize(sized[0])) + "/" + String(readSize(sized[2])));
log.push("deleted " + outcomes(deleted));
Object.defineProperty(Map.prototype, "size", original);
let restored = 0;
for (let n = 0; n < 50; ++n) for (const o of sized) restored += readSize(o);
log.push("restored " + restored);

// Getters that nothing read before: the accessor makes its function on first use.
function readDescription(o) {
    return o.description;
}
const described = [Object(Symbol("first")), Object(Symbol("second")), ...records("description", 10)];
const descriptions = new Map();
for (let n = 0; n < 50; ++n) for (const o of described) tally(descriptions, String(readDescription(o)));
log.push("descriptions " + outcomes(descriptions));

// Getters that nothing made before the site was compiled: the site gets hot with a DataView and a record, and only
// then sees typed arrays, whose `buffer` accessor of %TypedArray%.prototype no read made yet. Each receiver keeps its
// own count of outcomes.
function readBuffer(o) {
    return o.buffer;
}
function describeBuffer(value) {
    return value instanceof ArrayBuffer ? "buffer of " + value.byteLength : String(value);
}
const early = [
    ["DataView", new DataView(new ArrayBuffer(4))],
    ["record", { buffer: "data", f0: 0 }],
];
const late = [...early, ["Uint8Array", new Uint8Array(new ArrayBuffer(8))], ["Float64Array", new Float64Array(3)]];
const earlyCounts = early.map(() => new Map());
for (let n = 0; n < 300; ++n) {
    for (let i = 0; i < early.length; ++i) tally(earlyCounts[i], describeBuffer(readBuffer(early[i][1])));
}
for (let i = 0; i < early.length; ++i) log.push("before typed arrays: " + early[i][0] + " " + outcomes(earlyCounts[i]));
const lateCounts = late.map(() => new Map());
for (let n = 0; n < 100; ++n) {
    for (let i = 0; i < late.length; ++i) tally(lateCounts[i], describeBuffer(readBuffer(late[i][1])));
}
for (let i = 0; i < late.length; ++i) log.push("with typed arrays: " + late[i][0] + " " + outcomes(lateCounts[i]));

for (const line of log) print(line);
