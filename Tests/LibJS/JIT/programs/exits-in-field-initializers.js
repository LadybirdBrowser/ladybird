// Compiled code that leaves an initializer of a field has to continue the construct where the initializer was: the
// fields before it are there, and the ones after it get defined.

class Defaults {
    static value = 1;
    static get throwing() {
        if (Defaults.throws) throw new Error(`thrown with ${Object.keys(Defaults.object).join()}`);
        return 2;
    }
}

class Point {
    a = 1;
    b = Defaults.value * 2;
    #c = Defaults.value;
    d = "d";
    constructor(e) {
        this.e = e;
    }
    get c() {
        return this.#c;
    }
}

class Point3 extends Point {
    f = Defaults.value + 1;
    #g = [Defaults.value];
    h = this.#g[0];
    constructor(e) {
        super(e);
        this.i = e;
    }
}

function describePoint(e) {
    const point = new Point(e);
    return `${Object.keys(point)} ${Object.values(point)} ${point.c}`;
}
function describePoint3(e) {
    const point = new Point3(e);
    return `${Object.keys(point)} ${Object.values(point)} ${point.c}`;
}

for (let i = 0; i < 3000; ++i) {
    describePoint(i);
    describePoint3(i);
}
print(describePoint(1), describePoint3(2));
for (const value of [1.5, "text", 2n, { valueOf: () => 7 }]) {
    Defaults.value = value;
    for (const describe of [describePoint, describePoint3]) {
        try {
            print(describe(3));
        } catch (error) {
            print(error.name, error.message);
        }
    }
}
Defaults.value = 1;

// An initializer that throws on a late construct.
class Throws {
    first = (Defaults.object = this);
    second = 2;
    third = Defaults.throwing;
    fourth = 4;
}
class ThrowsToo extends Object {
    first = (Defaults.object = this);
    second = 2;
    third = Defaults.throwing;
    fourth = 4;
}
function construct(A) {
    try {
        return Object.keys(new A()).join();
    } catch (error) {
        return `${error.message}, has ${Object.keys(Defaults.object).join()}`;
    }
}
function constructBoth() {
    return `${construct(Throws)} ${construct(ThrowsToo)}`;
}
for (let i = 0; i < 3000; ++i) constructBoth();
print(constructBoth());
Defaults.throws = true;
print(constructBoth());
Defaults.throws = false;
print(constructBoth());

// The prototype of the prototype of the new target changes while the code is hot.
function Parent() {}
function prototypes(i) {
    if (i === 2500) Object.setPrototypeOf(Point.prototype, new Parent());
    const point = new Point(i);
    return point instanceof Parent && point.e === i && point.c === 1;
}
let instances = 0;
for (let i = 0; i < 3000; ++i) instances += prototypes(i);
print(instances);

// The "prototype" of the new target is replaced while the code is hot.
function Replaced(i) {
    this.value = i;
}
const originalPrototype = Replaced.prototype;
const replacementPrototype = {};
const early = new Replaced(0);
function directPrototype(i) {
    if (i === 2500) Replaced.prototype = replacementPrototype;
    const object = new Replaced(i);
    return Object.getPrototypeOf(object) === replacementPrototype && object.value === i;
}
let replacements = 0;
for (let i = 0; i < 3000; ++i) replacements += directPrototype(i);
print(replacements, Object.getPrototypeOf(early) === originalPrototype);

// One site that constructs several classes, whose fields have the same names at different offsets.
const classes = [
    class {
        x = 1;
        y = [2];
    },
    class {
        y = [1];
        x = 2;
    },
    class extends Point {
        x = 3;
        y = [4];
    },
    class extends Point3 {
        y = [5];
        x = 6;
    },
    class {
        z = 0;
        #x = 7;
        x = this.#x;
        y = [8];
    },
];
function sum(i) {
    const object = new classes[i % classes.length](i);
    return object.x * 10 + object.y[0];
}
let total = 0;
for (let i = 0; i < 5000; ++i) total += sum(i);
print(total);
