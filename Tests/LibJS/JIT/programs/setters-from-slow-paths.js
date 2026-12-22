// Setters that the slow paths of JIT code find in the caches of named and keyed puts. They must see their receiver,
// throw, change or delete their own property, run again from inside themselves and run out of stack like the full slow
// path calls them, and their results are not the values of the assignments.
"use strict";

const log = [];
const proto = {
    set stored(value) {
        this.storedValue = value * 3;
        return "ignored";
    },
    set thrower(value) {
        if (value === 13) throw new Error("setter threw for " + value);
        this.throwerValue = value;
    },
    set grower(value) {
        // Changes the receiver's shape the first time it runs for each object.
        if (!Object.hasOwn(this, "grown")) this.grown = 0;
        this.grown += value;
    },
    set depth(value) {
        this.seen = value;
        if (this.level > 0) this.child.depth = value + 1;
    },
    set stackNames(value) {
        const lines = new Error().stack.split("\n").slice(1, 4);
        this.names = lines.map(line => line.trim().split(" ")[1]).join(">");
    },
    get onlyGetter() {
        return "only getter";
    },
};
Object.defineProperty(proto, "selfDeleting", {
    set(value) {
        delete proto.selfDeleting;
        this.deletedWith = value;
    },
    configurable: true,
});

function make(i) {
    const o = Object.create(proto);
    // Give the receivers a few shapes, so that the puts below stay polymorphic.
    o["p" + (i % 3)] = i;
    o.base = i;
    return o;
}

const objects = [];
for (let i = 0; i < 48; ++i) objects.push(make(i));

function writeStored(o, value) {
    o.stored = value;
}
function writeKeyed(o, key, value) {
    o[key] = value;
}
function writeThrower(o, value) {
    try {
        o.thrower = value;
        return o.throwerValue;
    } catch (e) {
        return e.message;
    }
}
function writeGrower(o, value) {
    o.grower = value;
}

let sum = 0;
let thrown = 0;
for (let round = 0; round < 40; ++round) {
    for (let i = 0; i < objects.length; ++i) {
        const o = objects[(round * 7 + i) % objects.length];
        writeStored(o, i);
        sum += o.storedValue;
        writeKeyed(o, "stored", i + 2);
        sum += o.storedValue;
        if (typeof writeThrower(o, i) === "string") ++thrown;
        writeGrower(o, i);
    }
}
let grown = 0;
for (const o of objects) grown += o.grown;
log.push("sum " + sum + " thrown " + thrown + " grown " + grown);

// A setter's result is not the value of the assignment.
const assigned = (objects[3].stored = 5);
log.push("assigned " + assigned + " stored " + objects[3].storedValue);

// Strict code throws for an accessor without a setter, from named and keyed puts.
const key = "onlyGetter";
for (const put of [o => (o.onlyGetter = 1), o => (o[key] = 1)]) {
    let message = "no error";
    for (let i = 0; i < 30; ++i) {
        try {
            put(objects[i % objects.length]);
        } catch (e) {
            message = e.constructor.name;
        }
    }
    log.push("put to getter only: " + message);
}

// Sloppy code ignores it.
const sloppyPut = new Function("o", "k", "o.onlyGetter = 1; o[k] = 2; return o.onlyGetter;");
let sloppy = "";
for (let i = 0; i < 30; ++i) sloppy = sloppyPut(objects[i % objects.length], key);
log.push("sloppy put to getter only: " + sloppy);

// A setter that deletes itself.
for (let i = 0; i < 2; ++i) writeKeyed(objects[i], "selfDeleting", i);
log.push("deleted with " + objects[0].deletedWith + ", then own " + Object.hasOwn(objects[1], "selfDeleting"));

// A setter that runs the same put again for another receiver.
function chain(level) {
    const o = make(level);
    o.level = level;
    if (level > 0) o.child = chain(level - 1);
    return o;
}
const root = chain(30);
writeKeyed(root, "depth", 0);
let leaf = root;
while (leaf.level > 0) leaf = leaf.child;
log.push("depth " + leaf.seen);

// A setter that runs out of stack.
const deep = make(5);
Object.defineProperty(deep, "endless", {
    set(value) {
        writeKeyed(this, "endless", value);
    },
});
try {
    writeKeyed(deep, "endless", 1);
    log.push("endless setter returned");
} catch (e) {
    log.push("endless setter: " + e.constructor.name);
}

// The stack of a setter shows the frames of its callers.
for (let i = 0; i < 30; ++i) writeKeyed(objects[i % objects.length], "stackNames", i);
log.push("stack " + objects[29].names);

// Setters of primitives see the primitive as their this value, in strict and sloppy setters.
let thisTypes = "";
Object.defineProperty(String.prototype, "strictThis", {
    set(value) {
        thisTypes += value + ":" + typeof this + " ";
    },
    configurable: true,
});
Object.defineProperty(String.prototype, "sloppyThis", {
    set: new Function("value", "globalThis.sloppyThisType = typeof this;"),
    configurable: true,
});
for (let i = 0; i < 30; ++i) {
    thisTypes = "";
    writeKeyed("text", "strict" + "This", i);
    writeKeyed("text", "sloppy" + "This", i);
}
log.push("primitive this " + thisTypes + globalThis.sloppyThisType);

// A setter whose loop is long enough to be compiled while it runs, and whose types change.
Object.defineProperty(proto, "busy", {
    set(value) {
        let total = 0;
        for (let i = 0; i < 3000; ++i) total += i % 3 === 0 ? value : 0.5;
        this.busyTotal = total;
    },
    configurable: true,
});
let busy = 0;
for (let i = 0; i < 40; ++i) {
    const o = objects[i % objects.length];
    writeKeyed(o, "busy", i);
    busy += o.busyTotal;
}
log.push("busy " + busy);

// Allocation inside a setter keeps the receiver and the value alive.
Object.defineProperty(proto, "allocating", {
    set(value) {
        const garbage = [];
        for (let i = 0; i < 200; ++i) garbage.push([i, value]);
        this.allocated = garbage.length + value.length;
    },
    configurable: true,
});
let allocating = 0;
for (let i = 0; i < 60; ++i) {
    const o = objects[i % objects.length];
    writeKeyed(o, "allocating", "v" + i);
    allocating += o.allocated;
}
log.push("allocating " + allocating);

for (const line of log) print(line);
