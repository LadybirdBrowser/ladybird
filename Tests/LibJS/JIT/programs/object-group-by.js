const symbol = Symbol();
function group(items, key) {
    return Object.groupBy(items, (value, index) => {
        if (index === 0) return key;
        return value % 2;
    });
}
for (let i = 0; i < 500; ++i) {
    const groups = group([0, 1, 2, 3, 4], i & 1 ? 0 : "0");
    if (groups[0][2] !== 4 || groups[1][1] !== 3) throw new Error("incorrect group");
}

const input = [1, 2, 3];
const result = group(input, {
    [Symbol.toPrimitive]() {
        input.push(4);
        return symbol;
    },
});
print(result[symbol][0], result[0][1]);

const iteratorPrototype = Object.getPrototypeOf([][Symbol.iterator]());
let nextValue;
function groupArray(shouldThrow) {
    return Object.groupBy([1, 2, 3], value => {
        if (shouldThrow && value === 2) {
            iteratorPrototype.return = function () {
                nextValue = this.next().value;
                return {};
            };
            throw "stopped";
        }
        return value;
    });
}
for (let i = 0; i < 500; ++i) groupArray(false);
try {
    groupArray(true);
} catch (error) {
    print(error);
} finally {
    delete iteratorPrototype.return;
}
if (nextValue !== 3) throw new Error("iterator was not closed at the right index");
