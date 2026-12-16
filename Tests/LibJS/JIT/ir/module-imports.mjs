// OPTIONS: inline-depth=0

// Imports of immutable bindings and of module namespace objects are constants, and so are the immutable exports read
// from such an object. Mutable bindings are loaded from the environment of the module that declares them, and loaded
// again after a call. A function declaration is such a binding, whose value is checked before it is used as a constant.

import * as self from "./module-imports.mjs";
import { counter as importedCounter, increment as importedIncrement } from "./module-imports.mjs";

export const FIRST = 1;
export const SECOND = 2;
export let counter = 0;
export function increment() {
    ++counter;
}

function classify(value) {
    switch (value) {
        case self.FIRST:
            return "first";
        case self.SECOND:
            return "second";
    }
    return "other";
}
jit.prepare(classify);
for (let i = 0; i < 10; ++i) classify(i % 3);
jit.compile(classify);
if (classify(1) !== "first" || classify(2) !== "second" || classify(0) !== "other") throw new Error("wrong case");

// CHECK-FUNCTION: classify
// CHECK-PASS: graph building
// CHECK-NOT: GetImport
// CHECK-NOT: GetById
// CHECK-NOT: LoadEnvironmentBinding

function count() {
    const before = importedCounter;
    importedIncrement();
    return self.counter - before;
}
jit.prepare(count);
for (let i = 0; i < 10; ++i) count();
jit.compile(count);
if (count() !== 1 || counter !== 11) throw new Error("stale binding");

// CHECK-FUNCTION: count
// CHECK-PASS: global value numbering
// CHECK-COUNT-3: LoadEnvironmentBinding
// CHECK-COUNT-1: CheckValue
// CHECK-PASS: graph building
// CHECK-NOT: GetImport
// CHECK-NOT: GetById
