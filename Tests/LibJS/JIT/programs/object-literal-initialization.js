// The first fields of an object literal get values that were live as it was allocated. The object can then become old
// before the literal stores a child that was allocated later, which the next minor collection only finds by the write
// barrier of that store.

// Collections of a heap with little in it are never minor ones.
const ballast = [];
for (let i = 0; i < 120_000; ++i) ballast.push({ i, text: [i, i, i, i, i, i, i, i] });

// Allocates enough for minor collections, and then takes the memory of any child that they missed. What it makes stays
// reachable for a while, so that no allocation goes away.
const recent = new Array(64).fill(null);
function churn() {
    for (let i = 0; i < 400_000; ++i) recent[i % 64] = i % 2 ? { x: "reused" } : { i, text: [i, i, i, i, i, i, i, i] };
}

function child(x) {
    if (x < 0) gc();
    return { x };
}

function make(left, right) {
    return { left, right, again: left, fresh: child(left.x), last: right };
}

// The compiled code has to know both ways through child(), or it leaves before the store that matters.
for (let i = 0; i < 3_000; ++i) make({ x: i % 300 ? i : -1 }, { x: i });

for (let i = 1; i <= 4; ++i) {
    const { left, right, again, fresh, last } = (() => {
        const object = make({ x: -i }, { x: i });
        churn();
        return object;
    })();
    console.log(left.x, right.x, left === again, right === last, fresh.x);
}
