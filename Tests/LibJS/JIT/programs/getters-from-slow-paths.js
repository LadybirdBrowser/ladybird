// Getters that the slow paths of JIT code find in the VM's keyed property lookup cache: those of megamorphic named
// gets, and of keyed gets whose keys the instruction's own cache cannot match. They must see their receiver, throw,
// change or delete their own property, run again from inside themselves and run out of stack like the full slow path
// calls them.
"use strict";

const log = [];
const proto = {
    get value() {
        return this.base * 2;
    },
    get thrower() {
        if (this.base === 13) throw new Error("getter threw for " + this.base);
        return this.base;
    },
    get grower() {
        // Changes the receiver's shape the first time it runs for each object.
        if (!Object.hasOwn(this, "grown")) this.grown = this.base;
        return this.grown + 1;
    },
    get depth() {
        return this.level > 0 ? this.child.depth + 1 : 0;
    },
    get stackNames() {
        const lines = new Error().stack.split("\n").slice(1, 4);
        return lines.map(line => line.trim().split(" ")[1]).join(">");
    },
};
Object.defineProperty(proto, "selfDeleting", {
    get() {
        delete proto.selfDeleting;
        return "deleted itself";
    },
    configurable: true,
});

function make(i) {
    const o = Object.create(proto);
    // Give the receivers many shapes, so that the named gets below go megamorphic.
    o["p" + (i % 24)] = i;
    o.base = i;
    return o;
}

const objects = [];
for (let i = 0; i < 48; ++i) objects.push(make(i));

function readValue(o) {
    return o.value;
}
function readThrower(o) {
    try {
        return o.thrower;
    } catch (e) {
        return e.message;
    }
}
function readGrower(o) {
    return o.grower;
}
function readKeyed(o, key) {
    return o[key];
}

let sum = 0;
let thrown = 0;
let grown = 0;
for (let round = 0; round < 40; ++round) {
    for (let i = 0; i < objects.length; ++i) {
        const o = objects[(round * 7 + i) % objects.length];
        sum += readValue(o);
        if (typeof readThrower(o) === "string") ++thrown;
        grown += readGrower(o);
        // Keys made anew each time, which the instruction's own cache cannot match by identity.
        sum += readKeyed(o, "val" + "ue");
    }
}
log.push("sum " + sum + " thrown " + thrown + " grown " + grown);

// A getter that deletes itself.
log.push(readKeyed(objects[1], "self" + "Deleting") + " then " + readKeyed(objects[2], "self" + "Deleting"));

// A getter that runs the same get again for another receiver.
function chain(level) {
    const o = make(level);
    o.level = level;
    if (level > 0) o.child = chain(level - 1);
    return o;
}
log.push("depth " + readKeyed(chain(30), "dep" + "th"));

// A getter that runs out of stack.
const deep = make(5);
Object.defineProperty(deep, "endless", {
    get() {
        return readKeyed(this, "end" + "less");
    },
});
try {
    readKeyed(deep, "endless");
    log.push("endless getter returned");
} catch (e) {
    log.push("endless getter: " + e.constructor.name);
}

// The stack of a getter shows the frames of its callers.
let names = "";
for (let i = 0; i < 30; ++i) names = readKeyed(objects[i % objects.length], "stack" + "Names");
log.push("stack " + names);

// Getters of primitives see the primitive as their this value, in strict and sloppy getters.
Object.defineProperty(String.prototype, "strictThis", {
    get() {
        "use strict";
        return typeof this;
    },
    configurable: true,
});
Object.defineProperty(String.prototype, "sloppyThis", {
    get: new Function("return typeof this;"),
    configurable: true,
});
let primitiveThis = "";
for (let i = 0; i < 30; ++i)
    primitiveThis = readKeyed("text", "strict" + "This") + "/" + readKeyed("text", "sloppy" + "This");
log.push("primitive this " + primitiveThis);

// A getter whose loop is long enough to be compiled while it runs, and whose types change.
Object.defineProperty(proto, "busy", {
    get() {
        let total = 0;
        for (let i = 0; i < 3000; ++i) total += i % 3 === 0 ? this.base : 0.5;
        return total;
    },
    configurable: true,
});
let busy = 0;
for (let i = 0; i < 40; ++i) busy += readKeyed(objects[i % objects.length], "bu" + "sy");
log.push("busy " + busy);

// Allocation inside a getter keeps the receiver alive.
Object.defineProperty(proto, "allocating", {
    get() {
        const garbage = [];
        for (let i = 0; i < 200; ++i) garbage.push({ i, s: "x" + i });
        return this.base + garbage.length;
    },
    configurable: true,
});
let allocating = 0;
for (let i = 0; i < 60; ++i) allocating += readKeyed(objects[i % objects.length], "alloc" + "ating");
log.push("allocating " + allocating);

for (const line of log) print(line);
