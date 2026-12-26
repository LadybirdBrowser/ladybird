// Numbers of every kind, and values that are none, reach arithmetic that saw int32 and double operands.

const add = (x, y) => x + y;
const scale = x => x * 1.5;
const describe = value => (Object.is(value, -0) ? "-0" : String(value));

const values = [
    0,
    -0,
    1,
    -1,
    0.5,
    -0.5,
    2 ** 31 - 1,
    -(2 ** 31),
    2 ** 31,
    5e-324,
    1.7976931348623157e308,
    NaN,
    -NaN,
    Infinity,
    -Infinity,
    true,
    false,
    null,
    undefined,
    "7",
    "x",
    [],
    {},
    { valueOf: () => 4.5 },
];

for (const value of values) {
    for (let i = 0; i < 2_000; ++i) {
        add(i, i + 0.5);
        add(i + 0.5, i);
        scale(i % 2 ? i : i + 0.25);
    }
    console.log(describe(value), describe(add(value, 1.5)), describe(add(1.5, value)), describe(scale(value)));
}
for (const value of [Symbol("s"), 1n]) {
    for (const operation of [() => add(value, 1.5), () => scale(value)]) {
        try {
            console.log(describe(operation()));
        } catch (error) {
            console.log(error.name);
        }
    }
}
