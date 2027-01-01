const symbol = Symbol();
function item(i) {
    const object = { a: i, [symbol]: i + 1 };
    Object.defineProperty(object, "hidden", { value: i });
    return object;
}

function counts(object) {
    return [
        Object.keys(object).length,
        Object.getOwnPropertyNames(object).length,
        Object.getOwnPropertySymbols(object).length,
        Reflect.ownKeys(object).length,
    ];
}

function check(object, expected) {
    const actual = counts(object).join();
    if (actual !== expected) throw new Error(`expected ${expected}, got ${actual}`);
}

for (let i = 0; i < 500; ++i) check(item(i), "1,2,1,3");
const object = item(3);
object[0] = 4;
check(object, "2,3,1,4");
Object.defineProperty(object, 4, { value: 9 });
check(object, "2,4,1,5");
delete object[symbol];
check(object, "2,4,0,4");
check(new Uint8Array(2), "2,2,0,2");
check([1, , 3], "2,3,0,3");

let calls = 0;
const proxy = new Proxy(item(4), {
    ownKeys(target) {
        ++calls;
        return Reflect.ownKeys(target);
    },
});
check(proxy, "1,2,1,3");
print(calls);
