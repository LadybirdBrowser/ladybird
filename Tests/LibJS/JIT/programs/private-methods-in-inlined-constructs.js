// Compiled code adds the private methods and accessors of a class to the objects of its inlined constructs. They are
// those of the evaluation of the class that the constructor is from, also after compiled code exits.

function makeClass(name) {
    return class {
        #x;
        y = this.#twice(1);
        static isInstance(object) {
            return #twice in object && #value in object;
        }
        constructor(x) {
            this.#x = x;
            this.z = x + 1;
        }
        #twice(value) {
            return `${name}${value * 2}`;
        }
        get #value() {
            return this.#x;
        }
        set #value(value) {
            this.#x = value;
        }
        describe() {
            this.#value = this.#twice(this.#value);
            return `${this.y} ${this.z} ${this.#value} ${Object.keys(this).join()}`;
        }
    };
}

const A = makeClass("a");
const B = makeClass("b");
class C extends A {
    #twice() {
        return "c";
    }
    describe() {
        return `${super.describe()} ${this.#twice()}`;
    }
}

function makeA(x) {
    return new A(x);
}
function makeB(x) {
    return new B(x);
}
function makeC(x) {
    return new C(x);
}

const last = {};
for (let i = 0; i < 20000; ++i) {
    last.a = makeA(i);
    last.b = makeB(i);
    last.c = makeC(i);
}
for (const [name, object] of Object.entries(last)) {
    console.log(name, A.isInstance(object), B.isInstance(object), object.describe());
}

// `x + 1` exits here.
for (const make of [makeA, makeB, makeC]) {
    const object = make("s");
    console.log(A.isInstance(object), B.isInstance(object), object.describe());
}

const methods = new Set();
class D {
    static #add(object) {
        methods.add(object.#method);
    }
    #method() {}
    add() {
        D.#add(this);
    }
}
for (let i = 0; i < 20000; ++i) {
    new D().add();
}
console.log(methods.size);
