// The builtins that return their this value, %IteratorPrototype%[@@iterator], %AsyncIteratorPrototype%[@@asyncIterator]
// and the @@species getters, are no calls in compiled code: a call of one is its this value after the check of the
// callee, and a get of a @@species getter is the receiver after the checks of the getter.

function self(iterator) {
    return iterator[Symbol.iterator]();
}
jit.prepare(self);
for (let i = 0; i < 10; ++i) self([i].values());
jit.compile(self);

// CHECK-FUNCTION: self
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative
// CHECK: Return

// A @@species getter that a constructor inherits, as subclasses do, is known from the cache of a keyed get.
class MyMap extends Map {}
const species = Symbol.species;
function speciesOf(C) {
    return C[species];
}
jit.prepare(speciesOf);
for (let i = 0; i < 10; ++i) speciesOf(MyMap);
jit.compile(speciesOf);

// CHECK-FUNCTION: speciesOf
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: CheckAccessorFunction
// CHECK-NOT: CallSlowPath GetByValue
// CHECK-NOT: CallNativeAccessor
// CHECK: Return
