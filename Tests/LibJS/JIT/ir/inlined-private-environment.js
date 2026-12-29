// Each evaluation creates a new private name. Inlining a particular method
// fixes that name, but inlining by shared function data does not.

function makeClass() {
    return class {
        #x = 0;

        increment() {
            return ++this.#x;
        }

        static read(o) {
            if (o === null) return 0;
            return o.#x;
        }
    };
}

const A = makeClass();
const B = makeClass();
const a = new A();

function increment(o) {
    return o.increment();
}

function readWith(f, o) {
    return f(o);
}

jit.prepare(increment);
jit.prepare(readWith);
for (let i = 0; i < 20; ++i) {
    increment(a);
    // See both closures at the call, but only A's private name at the load.
    readWith(A.read, a);
    readWith(B.read, null);
}
jit.compile(increment);
jit.compile(readWith);

// CHECK-FUNCTION: increment
// CHECK-PASS: frame initialization
// CHECK: CheckShape
// CHECK-NOT: LoadFunctionEnvironment
// CHECK: LoadNamed +0
// CHECK-NOT: LoadFunctionEnvironment
// CHECK: StoreNamed +0

// CHECK-FUNCTION: readWith
// CHECK-PASS: frame initialization
// CHECK: CheckClosure
// CHECK: LoadFunctionEnvironment private
// CHECK: CheckValue
// CHECK: LoadNamed +0

if (increment(a) !== 21 || readWith(A.read, a) !== 21) throw new Error("Wrong private field");
try {
    readWith(B.read, a);
    throw new Error("Read another class's private field");
} catch (error) {
    if (!(error instanceof TypeError)) throw error;
}
