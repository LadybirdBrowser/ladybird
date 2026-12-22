// Reflect.get of an array with a string key that is an array index, or "length", calls its runtime helper, which
// answers them without exits.

const array = [1, 2, 3];
const proxy = new Proxy(array, {});
function get(target, key, receiver) {
    return Reflect.get(target, key, receiver);
}
jit.prepare(get);
for (let i = 0; i < 10; ++i) {
    get(array, "0", proxy);
    get(array, "length", proxy);
}
jit.compile(get);
if (get(array, "2", proxy) !== 3 || get(array, "length", proxy) !== 3) throw new Error("wrong gets");
if (jit.exitCount(get) !== 0) throw new Error("index strings exited");

// CHECK-FUNCTION: get
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ReflectGet
// CHECK-COUNT-0: CallNative
