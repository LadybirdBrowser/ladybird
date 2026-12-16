import * as self from "./namespace-live-bindings.mjs";
import * as source from "./namespace-live-bindings-source.mjs";

export * from "./namespace-live-bindings-source.mjs";
export * as inner from "./namespace-live-bindings-source.mjs";

function expectToBe(actual, expected, message) {
    if (actual !== expected) throw new Error(`${message}: expected ${String(expected)}, got ${String(actual)}`);
}

// Each read comes from the same place in the code, also once that place is hot.
function readCounter(namespace) {
    return namespace.counter;
}

for (let i = 0; i < 2000; ++i) {
    source.setCounter(i);
    expectToBe(readCounter(source), i, "direct export");
    expectToBe(readCounter(self), i, "star export");
    expectToBe(readCounter(self.inner), i, "export of a namespace");
}

// A read that throws as the binding is not initialized yet does not keep later reads from its value.
function readLate() {
    return self.late;
}

for (let i = 0; i < 2; ++i) {
    let error;
    try {
        readLate();
    } catch (e) {
        error = e;
    }
    expectToBe(error instanceof ReferenceError, true, "read before initialization");
}
export let late = "initialized";
expectToBe(readLate(), "initialized", "read after initialization");
late = "assigned";
expectToBe(readLate(), "assigned", "read after assignment");

expectToBe(self.inner, source, "namespace identity");
expectToBe(self[0], "numeric name", "number key");
expectToBe(self["0"], "numeric name", "string key");
expectToBe(0 in self, true, "has number key");
expectToBe(1 in self, false, "lacks number key");
expectToBe(self.missing, undefined, "missing export");
expectToBe("missing" in self, false, "lacks missing export");

export const passed = true;
