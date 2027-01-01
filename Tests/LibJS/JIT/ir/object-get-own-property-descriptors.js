// The helper must see both ordinary stores and writes through an alias of a typed array.
function describe(object) {
    return Object.getOwnPropertyDescriptors(object);
}
jit.prepare(describe);
for (let i = 0; i < 10; ++i) describe({ x: i });
jit.compile(describe);

const object = { x: 1 };
const first = describe(object);
object.x = 2;
if (first.x.value !== 1 || describe(object).x.value !== 2) throw new Error("stale descriptor");
const view = new Uint16Array([5]);
const alias = new Uint16Array(view.buffer);
function replace(view, alias, value) {
    const before = Object.getOwnPropertyDescriptors(view);
    alias[0] = value;
    const after = Object.getOwnPropertyDescriptors(view);
    return before[0].value + after[0].value;
}
jit.prepare(replace);
for (let i = 0; i < 10; ++i) replace(view, alias, i);
jit.compile(replace);
if (replace(view, alias, 12) !== 21) throw new Error("stale array buffer");

let traps = 0;
const proxy = new Proxy(object, {
    ownKeys(target) {
        ++traps;
        return Reflect.ownKeys(target);
    },
});
if (describe(proxy).x.value !== 2 || traps !== 1) throw new Error("wrong proxy fallback");

// CHECK-FUNCTION: describe
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectGetOwnPropertyDescriptors ({{[^,]+}}, {{v[0-9]+}})
