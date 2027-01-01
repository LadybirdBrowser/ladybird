// When each descriptor comes from storage the JIT can use the same
// helper for a new target and for an empty one supplied by the caller.
function define(target, properties) {
    Object.defineProperties(target, properties);
    return target.x;
}

function create(properties) {
    return Object.create(null, properties);
}

jit.prepare(define);
jit.prepare(create);
for (let i = 0; i < 10; ++i) {
    const properties = { x: { value: i } };
    define({}, properties);
    create(properties);
}
jit.compile(define);
jit.compile(create);

const properties = { x: { value: 42 }, 3: { value: 7 } };
const target = {};
if (define(target, properties) !== 42 || target[3] !== 7) throw new Error("wrong definitions");
const fresh = create(properties);
if (Object.getPrototypeOf(fresh) !== null || fresh.x !== 42) throw new Error("wrong object");

let calls = 0;
const indirect = {
    x: {
        get value() {
            return ++calls;
        },
    },
};
if (define({}, indirect) !== 1 || create(indirect).x !== 2) throw new Error("wrong getter count");

// CHECK-FUNCTION: define
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectDefineProperties
// CHECK-NOT: CallNative

// CHECK-FUNCTION: create
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectCreate ({{[^,]+}}, #null, {{v[0-9]+}})
