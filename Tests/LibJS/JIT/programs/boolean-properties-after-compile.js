// Property loads that got hot on objects of many shapes, and on strings and numbers, before anything looked up a
// property of a boolean, then meet booleans: compiled code has no %Boolean.prototype% to look their properties up in
// then, and must find what the interpreter finds, also after properties are added to %Boolean.prototype%.

function describe(value) {
    return String(value.kind) + "/" + typeof value.toString;
}

const objects = [];
for (let i = 0; i < 12; ++i) {
    const object = { kind: "object" + i };
    object["p" + i] = i;
    objects.push(object);
}
let warm = 0;
for (let i = 0; i < 1000; ++i) warm += describe(i % 3 === 0 ? "s" : i % 3 === 1 ? i : objects[i % 12]).length;
console.log("warm", warm);

console.log("true", describe(true), "false", describe(false));
Boolean.prototype.kind = "boolean";
console.log("with kind", describe(true), describe(false), describe(objects[3]), describe("s"), describe(7));
let late = 0;
for (let i = 0; i < 1000; ++i) late += describe(i % 2 === 0 ? i % 4 === 0 : objects[i % 12]).length;
console.log("late", late);
delete Boolean.prototype.kind;
console.log("without kind", describe(true), describe(1.5));
