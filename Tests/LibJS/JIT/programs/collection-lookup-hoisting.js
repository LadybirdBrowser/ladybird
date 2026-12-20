// Compiled code may move a lookup in a keyed collection out of a loop that
// writes no collection, but every lookup must see the entries that a change
// before it left: a change in the loop itself, one in a function the loop
// calls, and one through another reference to the same collection.

function lookups(map, key, n) {
    const results = [];
    for (let i = 0; i < n; ++i) results.push(map.has(key) + ":" + map.get(key));
    return results.join();
}

function changeInLoop(map, key, n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        results.push(map.get(key));
        map.set(key, i);
        results.push(map.has(key));
        map.delete(key);
    }
    return results.join();
}

function change(map, key, i) {
    if (i % 2) map.set(key, i);
    else map.delete(key);
}

function changeInCall(map, key, n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        change(map, key, i);
        results.push(map.has(key) + ":" + map.get(key));
    }
    return results.join();
}

function changeThroughAlias(map, alias, key, n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        results.push(map.get(key));
        if (i % 2) alias.set(key, i);
        else alias.delete(key);
    }
    return results.join();
}

// The same for Set, WeakSet and WeakMap lookups, where a collection of garbage
// in the loop drops the weak entries of keys that died.
function memberships(set, weakSet, weakMap, aliases, key, n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        results.push(set.has(key) + ":" + weakSet.has(key) + ":" + weakMap.get(key));
        if (i % 3 === 0) change(aliases.map, key, i);
        else if (i % 3 === 1) {
            aliases.set.delete(key);
            aliases.weakSet.delete(key);
            aliases.weakMap.delete(key);
        } else {
            aliases.set.add(key);
            aliases.weakSet.add(key);
            aliases.weakMap.set(key, i);
            gc();
        }
    }
    return results.join();
}

// The sizes of collections the loop changes, directly, in a call or through
// another reference.
function sizes(map, set, aliases, n) {
    const results = [];
    for (let i = 0; i < map.size && i < n; ++i) {
        results.push(map.size + "/" + set.size);
        if (i % 3 === 0) map.set("size" + i, i);
        else if (i % 3 === 1) change(aliases.map, "key", i);
        else aliases.set.add(i);
    }
    return results.join();
}

// Lookups exit where the receiver is no Map, and the builtin throws then. After
// such an exit the code is compiled again with a call of the builtin there.
function hasOf(map, key) {
    try {
        return map.has(key);
    } catch (e) {
        return e.constructor.name;
    }
}

let checksum = 0;
for (let i = 0; i < 2000; ++i) {
    const map = new Map([["key", "value"]]);
    checksum += lookups(map, "key", 4).length;
    checksum += changeInLoop(map, "key", 4).length;
    checksum += changeInCall(map, "key", 4).length;
    checksum += changeThroughAlias(map, map, "key", 4).length;
    checksum += sizes(new Map([["key", "value"]]), new Set(), { map, set: new Set() }, 6).length;
    if (i % 100 === 0) {
        const key = { name: "key" };
        const [set, weakSet, weakMap] = [new Set([key]), new WeakSet([key]), new WeakMap([[key, "value"]])];
        checksum += memberships(set, weakSet, weakMap, { map, set, weakSet, weakMap }, key, 6).length;
    }
}
const map = new Map([["key", "value"]]);
console.log(checksum);
console.log(lookups(map, "key", 3));
console.log(changeInLoop(map, "key", 3));
console.log(changeInCall(map, "key", 4));
console.log(changeThroughAlias(map, map, "key", 4));
const key = { name: "key" };
const [set, weakSet, weakMap] = [new Set([key]), new WeakSet([key]), new WeakMap([[key, "value"]])];
const sizeSet = new Set();
console.log(sizes(map, sizeSet, { map, set: sizeSet }, 6));
console.log(memberships(set, weakSet, weakMap, { map, set, weakSet, weakMap }, key, 6));

const notMaps = [Object.create(Map.prototype), new Set(["key"]), {}];
for (const notMap of notMaps) Object.setPrototypeOf(notMap, Map.prototype);
let hits = 0;
for (let round = 0; round < 3; ++round) {
    for (let i = 0; i < 2000; ++i) hits += hasOf(map, i % 2 ? "key" : "other");
    console.log(hits, notMaps.map(notMap => hasOf(notMap, "key")).join());
}
