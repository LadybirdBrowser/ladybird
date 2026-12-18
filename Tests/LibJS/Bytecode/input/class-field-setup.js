const key = "computed";
class Base {
    literal = 1;
    empty;
    call = Math.abs(-2);
    static notAnInstanceField = 3;
    #private = [];
    [key] = 4;
    #method() {}
    constructor(a = this.literal) {
        try {
            this.a = a;
        } catch {}
    }
}
class DefaultBase {
    x = 1;
    y = [];
}
class DefaultDerived extends Base {
    x = 1;
    y = [];
}
class Derived extends Base {
    x = 1;
    #y = [];
    constructor(a) {
        super(a);
        this.b = a;
    }
}
class DerivedWithArrow extends Base {
    x = 1;
    constructor(a) {
        (() => super(a))();
    }
}
for (const A of [Base, DefaultBase, DefaultDerived, Derived, DerivedWithArrow]) console.log(Object.keys(new A(5)).join());
