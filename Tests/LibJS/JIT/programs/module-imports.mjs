// Compiled code reads the imports of a module, and the exports of module namespace objects, as constants or straight
// from the environment of the module that declares them. They stay live: it sees every assignment, also those of
// functions of the other module that it inlines, and throws for bindings that are not initialized yet.
import * as self from "./module-imports.mjs";
import defaultExport, {
    FIRST as first,
    SECOND as second,
    object as importedObject,
    counter as importedCounter,
    increment as importedIncrement,
    replaceable as importedReplaceable,
    late as importedLate,
    Late as ImportedLate,
} from "./module-imports.mjs";
export * as nested from "./module-imports.mjs";
export { counter as renamed };

function early(read) {
    let errors = 0;
    for (let i = 0; i < 3000; ++i) {
        try {
            read();
        } catch (e) {
            if (!(e instanceof ReferenceError)) throw e;
            ++errors;
        }
    }
    return errors;
}
const readLate = () => importedLate;
const readLateExport = () => self.late;
const constructLate = () => new ImportedLate().value + new self.Late().value;
print(early(readLate), early(readLateExport), early(constructLate));

export const FIRST = 1;
export const SECOND = 2.5;
export const text = "text";
export const object = { value: 1 };
export let counter = 0;
export function increment() {
    ++counter;
}
export function replaceable() {
    return 1;
}
export function replace() {
    replaceable = () => 100;
}
export let late = 7;
export class Late {
    value = 8;
}
export default class {
    static value = 9;
}

print(early(readLate), early(readLateExport), early(constructLate));
print(readLate(), readLateExport(), constructLate());

function classify(value) {
    switch (value) {
        case self.FIRST:
            return "first";
        case self.SECOND:
            return "second";
        case self.text:
            return self.text;
        case self.object:
            return "object";
        case self.missing:
            return typeof self.missing;
        default:
            return "other";
    }
}
const counts = {};
for (let i = 0; i < 20000; ++i) {
    const name = classify([1, 2.5, "te" + "xt", object, undefined, {}, 3][i % 7]);
    counts[name] = (counts[name] ?? 0) + 1;
}
print(JSON.stringify(counts));

function live(n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        const before = importedCounter;
        importedIncrement();
        if (importedCounter !== before + 1 || self.counter !== before + 1 || self.renamed !== before + 1)
            throw new Error("stale");
        self.increment();
        if (self.nested.counter !== before + 2) throw new Error("stale through a nested namespace");
        sum += self.replaceable() + importedReplaceable() + first + second + self.object.value + defaultExport.value;
        importedObject.value ^= 1;
    }
    return sum;
}
for (let i = 0; i < 10; ++i) live(1000);
print(live(1000), counter);
replace();
for (let i = 0; i < 10; ++i) live(1000);
print(live(1000), counter);

function assign(assignment) {
    let errors = 0;
    for (let i = 0; i < 3000; ++i) {
        try {
            assignment(i);
        } catch (e) {
            if (!(e instanceof TypeError)) throw e;
            ++errors;
        }
    }
    return errors;
}
print(
    assign(i => (self.counter = i)),
    assign(i => (importedCounter = i)),
    assign(() => delete self.counter),
    counter
);

// Code that reads properties of several namespace-like objects at one place.
function readValue(object) {
    return object.FIRST;
}
let total = 0;
for (let i = 0; i < 20000; ++i) total += readValue(i % 3 === 0 ? self : { FIRST: i % 5 });
print(total, text, typeof self[Symbol.toStringTag], Object.keys(self).length);
