// The methods that make the iterators of Map, Set, arrays and typed arrays become calls of their runtime helpers where
// the call sites saw only them. The helpers decline (with the empty value) for receivers the builtins throw for, or
// convert, so that the slow path calls the builtin, and the site keeps its fast path afterwards.

function make(map, set, array, typed) {
    return [
        map.entries(),
        map.keys(),
        map.values(),
        map[Symbol.iterator](),
        set.values(),
        set.keys(),
        set.entries(),
        array.entries(),
        array.keys(),
        array[Symbol.iterator](),
        typed.entries(),
        typed.keys(),
        typed.values(),
    ];
}
jit.prepare(make);
const typed = new Uint8Array(2);
for (let i = 0; i < 10; ++i) make(new Map(), new Set(), [i], typed);
jit.compile(make);
make(new Map(), new Set(), [], typed);
try {
    make(Object.create(Map.prototype), new Set(), [], typed);
} catch {}
make(new Map(), new Set(), [], typed);

// CHECK-FUNCTION: make
// CHECK-PASS: graph building
// CHECK: [[ENTRIES:v[0-9]+]] = CallIntrinsic MapPrototypeEntries ([[MAP:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[ENTRIES]], #empty)
// CHECK: CallIntrinsic MapPrototypeKeys ([[MAP]])
// CHECK: CallIntrinsic MapPrototypeValues ([[MAP]])
// CHECK: CallIntrinsic MapPrototypeEntries ([[MAP]])
// CHECK: CallIntrinsic SetPrototypeValues ([[SET:v[0-9]+]])
// CHECK: CallIntrinsic SetPrototypeValues ([[SET]])
// CHECK: CallIntrinsic SetPrototypeEntries ([[SET]])
// CHECK: CallIntrinsic ArrayPrototypeEntries ([[ARRAY:v[0-9]+]])
// CHECK: CallIntrinsic ArrayPrototypeKeys ([[ARRAY]])
// CHECK: CallIntrinsic ArrayPrototypeValues ([[ARRAY]])
// CHECK: CallIntrinsic TypedArrayPrototypeEntries ([[TYPED:v[0-9]+]])
// CHECK: CallIntrinsic TypedArrayPrototypeKeys ([[TYPED]])
// CHECK: CallIntrinsic TypedArrayPrototypeValues ([[TYPED]])
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative
