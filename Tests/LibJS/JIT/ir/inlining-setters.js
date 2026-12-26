// Stores inline the setters they call, and call setters that cannot be inlined directly.

class Box {
    stored = 0;
    set value(x) {
        this.stored = x;
    }
}
class Doubler {
    stored = 0;
    set value(x) {
        this.stored = x * 2;
    }
}
class Catcher {
    stored = 0;
    set value(x) {
        try {
            this.stored = x();
        } catch {
            this.stored = 1;
        }
    }
}
class OtherCatcher {
    stored = 0;
    set value(x) {
        try {
            this.stored = x();
        } catch {
            this.stored = 2;
        }
    }
}
const box = new Box();
const doubler = new Doubler();
const catcher = new Catcher();
const otherCatcher = new OtherCatcher();
const plain = { value: 0 };

// NB: Functions that caught an exception are not inlined.
function throwIfOdd(i) {
    if (i % 2) throw new Error();
    return i;
}

function setOne(o, v) {
    o.value = v;
}
jit.prepare(setOne);
for (let i = 0; i < 20; ++i) setOne(box, i);
jit.compile(setOne);

// CHECK-FUNCTION: setOne
// CHECK-PASS: frame initialization
// CHECK: CheckAccessorFunction
// CHECK-SAME: Setter
// CHECK: StoreNamed
// CHECK-NOT: CallSlowPath PutById

function setSeveral(o, v) {
    o.value = v;
}
jit.prepare(setSeveral);
for (let i = 0; i < 20; ++i) {
    setSeveral(box, i);
    setSeveral(doubler, i);
    setSeveral(plain, i);
}
jit.compile(setSeveral);

// CHECK-FUNCTION: setSeveral
// CHECK-PASS: frame initialization
// CHECK: ShapeSwitch
// CHECK-COUNT-2: CheckAccessorFunction
// CHECK-COUNT-3: StoreNamed
// CHECK-NOT: CallSlowPath PutById

function setCatcher(o, v) {
    o.value = v;
}
jit.prepare(setCatcher);
for (let i = 0; i < 20; ++i) setCatcher(catcher, () => throwIfOdd(i));
jit.compile(setCatcher);

// CHECK-FUNCTION: setCatcher
// CHECK-PASS: graph building
// CHECK: CheckAccessorFunction
// CHECK: CallDirect
// CHECK-NOT: CallSlowPath PutById

function setSeveralCatchers(o, v) {
    o.value = v;
}
jit.prepare(setSeveralCatchers);
for (let i = 0; i < 20; ++i) {
    setSeveralCatchers(catcher, () => throwIfOdd(i));
    setSeveralCatchers(otherCatcher, () => throwIfOdd(i));
}
jit.compile(setSeveralCatchers);

// CHECK-FUNCTION: setSeveralCatchers
// CHECK-PASS: graph building
// CHECK: ShapeSwitch
// CHECK-COUNT-2: CallDirect
// CHECK-NOT: CallSlowPath PutById

function setBoxOrCatcher(o, v) {
    o.value = v;
}
jit.prepare(setBoxOrCatcher);
for (let i = 0; i < 20; ++i) {
    setBoxOrCatcher(box, i);
    setBoxOrCatcher(catcher, () => throwIfOdd(i));
}
jit.compile(setBoxOrCatcher);

// CHECK-FUNCTION: setBoxOrCatcher
// CHECK-PASS: graph building
// CHECK: ShapeSwitch
// CHECK-COUNT-2: CheckAccessorFunction
// CHECK-COUNT-1: CallDirect
// CHECK-NOT: CallSlowPath PutById
