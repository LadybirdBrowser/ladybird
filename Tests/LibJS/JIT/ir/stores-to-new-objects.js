// REQUIRES: inline-allocation

function Box(x) {
    this.x = x;
}

// A store to an object that nothing else has seen cannot change another one, so `v.x` is not read again.

function storeToNewObject(v) {
    const before = v.x;
    const box = new Box(1);
    box.x = before + 1;
    return [before + v.x, box];
}
const v = new Box(20);
jit.prepare(storeToNewObject);
for (let i = 0; i < 10; ++i) storeToNewObject(v);
jit.compile(storeToNewObject);
const [twice, box] = storeToNewObject(v);
if (twice !== 40 || box.x !== 21) throw new Error("wrong result of a store to a new object");

// CHECK-FUNCTION: storeToNewObject
// CHECK-PASS: check elimination
// CHECK: LoadNamed +0
// CHECK: [[BOX:v\d+]] = AllocateObject
// CHECK: StoreNamed +0 ([[BOX]],
// CHECK-NOT: LoadNamed +0
// CHECK: Return

// Once the object got away, another value may be it, whose property is read again after the store.

function storeToEscapedObject(list, i) {
    const box = new Box(1);
    list[i & 1] = box;
    const alias = list[(i + 2) & 1];
    const old = alias.x;
    box.x = old + 1;
    return old * 100 + alias.x;
}
const list = [new Box(1), new Box(1)];
jit.prepare(storeToEscapedObject);
for (let i = 0; i < 10; ++i) storeToEscapedObject(list, i);
jit.compile(storeToEscapedObject);
if (storeToEscapedObject(list, 1) !== 102) throw new Error("a stale property was read");

// CHECK-FUNCTION: storeToEscapedObject
// CHECK-PASS: check elimination
// CHECK: [[BOX:v\d+]] = AllocateObject
// CHECK: LoadNamed +0
// CHECK: StoreNamed +0 ([[BOX]],
// CHECK: LoadNamed +0
