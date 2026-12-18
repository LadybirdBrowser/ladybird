// REQUIRES: inline-allocation
// A construct of a base constructor adds its fields to the `this` it creates without a check of its shape. A derived
// constructor with literal fields adds them to `this` once it checked the shape they start from. One with private
// methods initializes its instance elements through the slow path of BindThisFromSuperCall, in the published frames of
// the inlined construct. A constructor that is not inlined adds its fields through the property lookup caches.

class A {
    a = 1;
    b = 2;
    constructor(x) {
        this.x = x;
    }
}
class B extends A {
    c = 3;
    constructor(x) {
        super(x);
    }
}
class C extends A {
    #m() {}
    constructor(x) {
        super(x);
    }
}
class D {
    a = 1;
    #b = 2;
    b() {
        return this.#b;
    }
}
function makeBase(i) {
    return new A(i).x;
}
function makeDerived(i) {
    return new B(i).x;
}
function makeDerivedWithPrivateMethod(i) {
    return new C(i).x;
}
function makeWithPrivateField() {
    return new D().b();
}
jit.prepare(D);
jit.prepare(makeBase);
jit.prepare(makeDerived);
jit.prepare(makeDerivedWithPrivateMethod);
jit.prepare(makeWithPrivateField);
for (let i = 0; i < 10; ++i) {
    makeBase(i);
    makeDerived(i);
    makeDerivedWithPrivateMethod(i);
    makeWithPrivateField();
}
jit.compile(makeBase);
jit.compile(makeDerived);
jit.compile(makeDerivedWithPrivateMethod);
jit.compile(makeWithPrivateField);
jit.compile(D);

// CHECK-FUNCTION: makeBase
// CHECK-PASS: graph building
// CHECK-NOT: CallConstruct
// CHECK: AllocateObject
// CHECK-NOT: CheckShape
// CHECK: AddNamed
// CHECK-NOT: CheckShape
// CHECK: AddNamed
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: makeDerived
// CHECK-PASS: graph building
// CHECK-NOT: CallConstruct
// CHECK-NOT: SuperCall
// CHECK: AllocateObject
// CHECK: AddNamed
// CHECK: AddNamed
// CHECK: CheckShape
// CHECK: AddNamed
// CHECK-NOT: BindThisFromSuperCall
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: makeDerivedWithPrivateMethod
// CHECK-PASS: graph building
// CHECK-NOT: CallConstruct
// CHECK: AllocateObject
// CHECK: CallSlowPath BindThisFromSuperCall
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: makeWithPrivateField
// CHECK-PASS: graph building
// CHECK: AllocateObject
// CHECK-NOT: CheckShape
// CHECK: AddNamed
// CHECK-NOT: CheckShape
// CHECK: AddNamed
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: D
// CHECK-PASS: graph building
// CHECK: ProbePropertyStore
// CHECK: CallSlowPath DefineField
// CHECK: ProbeFieldDefinition
// CHECK: CallSlowPath DefineField
