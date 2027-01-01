function make(attributes) {
    return Object.defineProperty({}, "x", attributes);
}
const p = {};
const data = Object.create(p);
data.value = 41;
for (let i = 0; i < 100; ++i) {
    if (make(data).x !== 41) throw new Error("bad descriptor");
}
console.log(Object.keys(make(data)).length);
p.enumerable = true;
console.log(Object.keys(make(data)).length);
delete p.enumerable;
console.log(Object.keys(make(data)).length);
let gets = 0;
Object.defineProperty(data, "value", {
    get() {
        return ++gets;
    },
    enumerable: true,
    configurable: true,
});
console.log(make(data).x, make(data).x, gets);

const fields = {
    enumerable: true,
    value: 2,
    configurable: true,
    writable: true,
};
for (let i = 0; i < 100; ++i) make(fields);
const saved = Object.getOwnPropertyDescriptor(Object.prototype, "get");
try {
    Object.defineProperty(Object.prototype, "get", {
        value: undefined,
        configurable: true,
    });
    try {
        make(fields);
    } catch (e) {
        console.log(e.name);
    }
} finally {
    delete Object.prototype.get;
    if (saved) Object.defineProperty(Object.prototype, "get", saved);
}

let trace = [];
const exotic = new Proxy(fields, {
    has(t, k) {
        trace.push("has " + k);
        return k in t;
    },
    get(t, k) {
        trace.push("get " + k);
        return t[k];
    },
});
console.log(make(exotic).x, trace.join(","));
const dict = {};
for (let i = 0; i < 150; ++i) dict["k" + i] = i;
dict.value = 99;
for (let i = 0; i < 100; ++i) make(dict);
delete dict.k1;
dict.k1 = 7;
console.log(make(dict).x);
delete dict.value;
dict.get = () => 24;
console.log(make(dict).x);
