// Object.hasOwn and Reflect.has probe whether an object has a property, and Reflect.get, the getter of
// Object.prototype.__proto__ and Error.isError look their results up through runtime helpers, all without a native
// frame.

class A {
    m() {}
}
const objects = [new A(), { a: 1 }, { m: 2 }];
function has(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) {
        const object = objects[i % 3];
        if (Object.hasOwn(object, "m")) ++total;
        if (Reflect.has(object, "m")) total += 2;
    }
    return total;
}
jit.prepare(has);
has(30);
jit.compile(has);
if (has(3) !== 5) throw new Error("wrong has");

// CHECK-FUNCTION: has
// CHECK-PASS: frame initialization
// CHECK: ProbeHasOwnProperty
// CHECK: ProbeHasProperty
// CHECK-NOT: CallNative
// CHECK-NOT: CallSlowPath

function lookUp(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) {
        const object = objects[i % 3];
        if (object.__proto__ === A.prototype) ++total;
        if (Reflect.get(object, "a") === 1) total += 2;
        if (Error.isError(object)) total += 4;
    }
    return total;
}
jit.prepare(lookUp);
lookUp(30);
jit.compile(lookUp);
if (lookUp(3) !== 3) throw new Error("wrong lookups");

// CHECK-FUNCTION: lookUp
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectPrototypeProtoGetter
// CHECK: CallIntrinsic ReflectGet
// CHECK: CallIntrinsic ErrorIsError
// CHECK-NOT: CallNative

// A site that got a value the probe cannot tell exits once, and keeps its probe in the next code, with the call's
// slow path for such values.

function hasKey(object, key) {
    return Object.hasOwn(object, key);
}
jit.prepare(hasKey);
for (let i = 0; i < 10; ++i) hasKey(objects[i % 3], "a");
jit.compile(hasKey);
if (hasKey("string", "length") !== true) throw new Error("wrong primitive");
if (!hasKey(new Proxy({ a: 1 }, {}), "a")) throw new Error("wrong proxy");
jit.discard(hasKey);
jit.compile(hasKey);
if (hasKey(objects[1], "a") !== true) throw new Error("wrong key");

// CHECK-FUNCTION: hasKey
// CHECK-PASS: frame initialization
// CHECK: ProbeHasOwnProperty
// CHECK: CallSlowPath
// CHECK-NOT: Exit SlowPath

// The same for the helper of Reflect.get, which declines for accessors.

const withGetter = {
    get a() {
        return 5;
    },
};
function getA(object) {
    return Reflect.get(object, "a");
}
jit.prepare(getA);
for (let i = 0; i < 10; ++i) getA(objects[1]);
jit.compile(getA);
if (getA(withGetter) !== 5) throw new Error("wrong getter");
jit.discard(getA);
jit.compile(getA);
if (getA(objects[1]) !== 1) throw new Error("wrong value");

// CHECK-FUNCTION: getA
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ReflectGet
// CHECK: CallSlowPath
// CHECK-NOT: Exit SlowPath
