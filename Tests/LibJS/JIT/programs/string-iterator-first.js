function firstValue(text) {
    return text[Symbol.iterator]().next().value;
}

function firstDone(text) {
    return text[Symbol.iterator]().next().done;
}

function twoSteps(text) {
    const iterator = text[Symbol.iterator]();
    const first = iterator.next().value;
    return first + iterator.next().value;
}

const inputs = ["", "a", "ñ", "雪!", "😃abc", "\ud800!", "\udc00", "😃ab".repeat(512)];
const expected = [undefined, "a", "ñ", "雪", "😃", "\ud800", "\udc00", "😃"];
for (let i = 0; i < 2048; ++i) {
    const index = i % inputs.length;
    if (firstValue(inputs[index]) !== expected[index]) throw new Error("first value");
    if (firstDone(inputs[index]) !== (index === 0)) throw new Error("first done");
    if (twoSteps("😃az") !== "😃a") throw new Error("observable iterator");
}

const prototype = Object.getPrototypeOf(""[Symbol.iterator]());
const saved = Object.getOwnPropertyDescriptor(prototype, "next");
let gets = 0;
let calls = 0;
try {
    Object.defineProperty(prototype, "next", {
        configurable: true,
        get() {
            ++gets;
            return function () {
                ++calls;
                return { value: saved.value.call(this).value + "!", done: 42 };
            };
        },
    });
    if (firstValue("a") !== "a!" || firstDone("z") !== 42) throw new Error("changed next");
    if (gets !== 2 || calls !== 2) throw new Error("iterator access count");
} finally {
    Object.defineProperty(prototype, "next", saved);
}

const receiver = {
    [Symbol.iterator]() {
        return { next: () => ({ value: 123, done: 456 }) };
    },
};
if (firstValue(receiver) !== 123 || firstDone(receiver) !== 456) throw new Error("other receiver");
console.log(firstValue("abc"), firstDone(""));
