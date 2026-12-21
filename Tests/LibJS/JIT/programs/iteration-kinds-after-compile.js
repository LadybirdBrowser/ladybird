// A for-of loop that only iterated arrays while it got hot, before the realm made any Map or Set, then meets Maps, Sets,
// strings and iterators of each, gets hot again with them, and meets changed iteration methods. Compiled code only gets
// the cases of the kinds its loop got when it was compiled, so what it sees must be the interpreter's in each phase.

function sum(iterable) {
    let total = 0;
    for (const value of iterable) total += value;
    return total;
}

let warm = 0;
for (let i = 0; i < 1000; ++i) warm += sum([i, 1]);
console.log("arrays", warm);

const map = new Map([
    [1, 10],
    [2, 20],
]);
const set = new Set([3, 4]);
let late = "";
for (let i = 0; i < 1000; ++i) {
    const kind = i % 5;
    if (kind === 0) late = sum(map.values());
    else if (kind === 1) late = sum(set);
    else if (kind === 2) late = sum("ab");
    else if (kind === 3) late = sum([i, 2].values());
    else late = sum(set.values());
}
console.log("last of mixed", late);
console.log("map values", sum(map.values()), "map keys", sum(map.keys()));
console.log("set", sum(set), "string", sum("xyz"), "array iterator", sum([5, 6].values()));

const builtinSetIterator = Set.prototype[Symbol.iterator];
Set.prototype[Symbol.iterator] = function* () {
    yield 100;
};
console.log("replaced Set iterator", sum(set));
Set.prototype[Symbol.iterator] = builtinSetIterator;
console.log("restored Set iterator", sum(set));

const builtinMapIteratorNext = Object.getPrototypeOf(map.values()).next;
Object.getPrototypeOf(map.values()).next = function () {
    return { done: true };
};
console.log("replaced Map iterator next", sum(map.values()));
Object.getPrototypeOf(map.values()).next = builtinMapIteratorNext;
console.log("restored Map iterator next", sum(map.values()));
