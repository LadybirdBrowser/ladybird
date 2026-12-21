// Reflect.construct and Reflect.apply, hot, with argument lists of every kind CreateListFromArrayLike takes: empty,
// packed and holey arrays, holes whose prototype has the index, arguments objects, array-likes whose length and
// elements are getters, and lists whose length or elements throw. Each list is read once per call, in order, and the
// errors are the builtins'.

const log = [];

class Point {
    constructor(x, y) {
        this.x = x;
        this.y = y;
        this.count = arguments.length;
    }
}
function sum(a, b, c) {
    return `${a}|${b}|${c}|${arguments.length}`;
}

const proto = [];
proto[1] = "inherited";
const holeyWithProto = [0, , 2];
Object.setPrototypeOf(holeyWithProto, proto);
function argumentsOf() {
    return arguments;
}
const getters = {
    get length() {
        log.push("length");
        return 2;
    },
    get 0() {
        log.push("0");
        return "a";
    },
    get 1() {
        log.push("1");
        return "b";
    },
};
const throwingLength = {
    get length() {
        throw new Error("length");
    },
};
const throwingElement = {
    length: 2,
    0: "a",
    get 1() {
        throw new Error("element");
    },
};
const long = [];
for (let i = 0; i < 20; ++i) long.push(i);
const longHoley = long.slice();
delete longHoley[3];

const lists = [
    ["empty", []],
    ["packed", [1, 2]],
    ["holey", [1, , 3]],
    ["holey with prototype", holeyWithProto],
    ["arguments", argumentsOf(4, 5)],
    ["getters", getters],
    ["long", long],
    ["long holey", longHoley],
    ["string", "ab"],
    ["throwing length", throwingLength],
    ["throwing element", throwingElement],
    ["undefined", undefined],
];

function construct(list) {
    const point = Reflect.construct(Point, list);
    return `${point.x}|${point.y}|${point.count}`;
}
function apply(list) {
    return Reflect.apply(sum, null, list);
}

function describe(f, list) {
    try {
        return f(list);
    } catch (e) {
        return `${e.constructor.name}: ${e instanceof TypeError ? "type" : e.message}`;
    }
}

for (const [name, list] of lists) {
    for (const f of [construct, apply]) {
        let first;
        for (let round = 0; round < 300; ++round) {
            log.length = 0;
            const result = `${describe(f, list)} [${log.join(",")}]`;
            if (round === 0) first = result;
            else if (result !== first) throw new Error(`${name} ${f.name}: ${result} after ${first}`);
        }
        console.log(`${name} ${f.name}: ${first}`);
    }
}
