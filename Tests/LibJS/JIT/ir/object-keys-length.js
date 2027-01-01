function sameLength(object, array) {
    const keys = Object.keys(object);
    return array.length === keys.length;
}
jit.prepare(sameLength);
for (let i = 0; i < 10; ++i) sameLength({ a: i }, [i]);
jit.compile(sameLength);

// CHECK-FUNCTION: sameLength
// CHECK-PASS: dead code elimination
// CHECK: CheckShape
// CHECK: BranchPlainNamedObject
// CHECK-COUNT-0: CallIntrinsic ObjectKeysLength
// CHECK: CheckArray
// CHECK: LoadElementsLength
// CHECK-NOT: LoadElementsLength

const extraIndex = { a: 1 };
extraIndex[0] = 2;
if (!sameLength(extraIndex, [1, 2])) throw new Error("index missed on the same shape");
if (sameLength({ b: 42, a: 1 }, [1])) throw new Error("wrong shape");

function keyCount(object) {
    return Object.keys(object).length;
}
jit.prepare(keyCount);
for (let i = 0; i < 10; ++i) keyCount([1, 2, 3]);
jit.compile(keyCount);

// CHECK-FUNCTION: keyCount
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectKeysLength
// CHECK-COUNT-0: CallNative

function checkCount(object, expected) {
    const actual = keyCount(object);
    if (actual !== expected) throw new Error(`expected ${expected} keys, got ${actual}`);
}

const array = [1, 2, 3];
checkCount(array, 3);
delete array[1];
array[Symbol()] = 42;
array.x = 4;
array.length = 100000;
checkCount(array, 3);
array[90000] = 4;
Object.defineProperty(array, 2, { enumerable: false });
checkCount(array, 3);
checkCount({ a: 1, 0: 2, b: 3, 5: 4 }, 4);
checkCount(
    {
        get a() {
            throw new Error("unexpected get");
        },
    },
    1
);
checkCount("a😀", 3);
checkCount(42, 0);
const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
const view = new Uint8Array(buffer);
checkCount(view, 4);
buffer.resize(7);
checkCount(view, 7);
buffer.transfer();
checkCount(view, 0);
if (jit.exitSites(keyCount).length !== 0) throw new Error("exited on a key count");

const log = [];
const proxy = new Proxy(
    { a: 1 },
    {
        ownKeys() {
            log.push("keys");
            return ["a"];
        },
        getOwnPropertyDescriptor(target, key) {
            log.push(key);
            return Reflect.getOwnPropertyDescriptor(target, key);
        },
    }
);
checkCount(proxy, 1);
if (log.join() !== "keys,a") throw new Error("wrong proxy traps");
