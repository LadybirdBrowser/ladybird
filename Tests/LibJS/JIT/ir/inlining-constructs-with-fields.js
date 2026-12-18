// REQUIRES: inline-allocation
// A construct of a base constructor adds its private methods and fields to the `this` it creates without a check of its
// shape. A derived constructor adds its fields to the `this` that super() returned, without a check of its shape
// either, also if it is a default constructor. It adds private methods through a slow path, in the published frames of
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
class E extends A {
    c = 3;
    #d = [];
}
class D {
    a = 1;
    #b = 2;
    b() {
        return this.#b;
    }
}
class F {
    #x = 1;
    #m() {
        return this.#x;
    }
    get #a() {
        return this.#m();
    }
    get() {
        return this.#a;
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
function makeDefaultDerived(i) {
    return new E(i).x;
}
function makeWithPrivateField() {
    return new D().b();
}
function makeWithPrivateMethods() {
    return new F();
}
jit.prepare(D);
jit.prepare(makeBase);
jit.prepare(makeDerived);
jit.prepare(makeDerivedWithPrivateMethod);
jit.prepare(makeDefaultDerived);
jit.prepare(makeWithPrivateField);
jit.prepare(makeWithPrivateMethods);
for (let i = 0; i < 10; ++i) {
    makeBase(i);
    makeDerived(i);
    makeDerivedWithPrivateMethod(i);
    makeDefaultDerived(i);
    makeWithPrivateField();
    makeWithPrivateMethods();
}
jit.compile(makeBase);
jit.compile(makeDerived);
jit.compile(makeDerivedWithPrivateMethod);
jit.compile(makeDefaultDerived);
jit.compile(makeWithPrivateField);
jit.compile(makeWithPrivateMethods);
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
// CHECK-NOT: BindThisFromSuperCall
// CHECK-NOT: CallConstruct
// CHECK-PASS: check elimination
// CHECK: AllocateObject
// CHECK-NOT: CheckShape
// CHECK: AddNamed +0
// CHECK-NOT: CheckShape
// CHECK: AddNamed +1
// CHECK-NOT: CheckShape
// CHECK: AddNamed +2
// CHECK-NOT: CheckShape
// CHECK: AddNamed +3
// CHECK-NOT: CheckShape

// CHECK-FUNCTION: makeDerivedWithPrivateMethod
// CHECK-PASS: graph building
// CHECK-NOT: CallConstruct
// CHECK: AllocateObject
// CHECK-NOT: BindThisFromSuperCall
// CHECK: CallSlowPath AddPrivateMethods
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: makeDefaultDerived
// CHECK-PASS: graph building
// CHECK-NOT: CallConstruct
// CHECK-NOT: SuperCall
// CHECK: AllocateObject
// CHECK: AddNamed +3
// CHECK-NOT: BindThisFromSuperCall
// CHECK: AllocateArray
// CHECK: AddNamed +4
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: makeWithPrivateField
// CHECK-PASS: graph building
// CHECK: AllocateObject
// CHECK-NOT: CheckShape
// CHECK: AddNamed
// CHECK-NOT: CheckShape
// CHECK: AddNamed
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: makeWithPrivateMethods
// CHECK-PASS: graph building
// CHECK: AllocateObject
// CHECK-NOT: CallSlowPath
// CHECK: AddNamed +0
// CHECK-NOT: CheckShape
// CHECK: AddNamed +1
// CHECK-NOT: CheckShape
// CHECK: AddNamed +2
// CHECK-NOT: CallSlowPath

// CHECK-FUNCTION: D
// CHECK-PASS: graph building
// CHECK: ProbePropertyStore
// CHECK: CallSlowPath DefineField
// CHECK: ProbeFieldDefinition
// CHECK: CallSlowPath DefineField
