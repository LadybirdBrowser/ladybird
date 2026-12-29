// Switches over integers, whose JIT code compares with some cases one after the other, searches for others, and jumps
// through tables where the cases are close to each other. Each is compared with a lookup of the case.

const MIN = -2147483648;
const MAX = 2147483647;
const range = (first, count, step = 1) => Array.from({ length: count }, (_, i) => first + i * step);

const caseLists = {
    four: [3, 1, 4, 2],
    five: [5, 3, 1, 4, 2],
    // Tables have up to five values for each case.
    asWideAsTables: [0, 1, 2, 3, 24],
    widerThanTables: [0, 1, 2, 3, 25],
    everyFifth: range(-20, 12, 5),
    everySixth: range(-20, 12, 6),
    negative: range(-9, 7),
    lowest: range(MIN, 8),
    highest: range(MAX - 7, 8),
    both: [...range(MIN, 6), ...range(-2, 5), ...range(MAX - 5, 6)],
    farApart: [MIN, -1000000, -1000, 0, 1000, 1000000, MAX],
    clusters: range(0, 32).flatMap(cluster => range(cluster * 100, 5)),
    unevenClusters: [1, ...range(50, 6), 200, 300, ...range(400, 9, 2), 1000, 5000, ...range(9000, 5)],
    tableThenFew: [...range(0, 6), 500, 900],
    fewThenTable: [-900, -500, ...range(0, 6)],
    shuffled: [7, 2, 9, 4, 1, 8, 3, 6, 5, 0],
    duplicates: [1, 2, 3, 2, 4, 5, 1, 6],
};

// How the code makes the value an integer, or leaves that to what it saw.
const conversions = { int32: "x | 0", masked: "x & 1023", asIs: "x" };

function makeSwitch(cases, value, body) {
    const clauses = cases.map((x, i) => `case ${x}: ${body(i)}`).join("\n");
    return new Function("x", `let result = -1;\nswitch (${value}) {\n${clauses}\n}\nreturn result;`);
}

const others = [MIN, MIN + 1, -1, 0, 1, MAX - 1, MAX, 1.5, -0, NaN, 4294967297, "1", "3", null, undefined, true];
let checks = 0;
for (const [name, cases] of Object.entries(caseLists)) {
    const inputs = [...new Set([...cases.flatMap(x => [x - 1, x, x + 1]), ...others])];
    for (const [conversion, value] of Object.entries(conversions)) {
        const convert = new Function("x", `return ${value};`);
        const breaking = makeSwitch(cases, value, i => `result = ${i}; break;`);
        // Every third clause ends the switch, and the others go on to the next one.
        const falling = makeSwitch(cases, value, i => `result += ${i + 2};${i % 3 === 2 ? " break;" : ""}`);
        const expected = inputs.map(x => {
            const index = cases.indexOf(convert(x));
            let sum = -1;
            for (let i = index; i >= 0 && i < cases.length; ++i) {
                sum += i + 2;
                if (i % 3 === 2) break;
            }
            return [index, sum];
        });
        for (let round = 0; round < 6; ++round) {
            // The code learns from integers first, and gets everything else later.
            const count = round < 3 ? inputs.length - 9 : inputs.length;
            for (let i = 0; i < count; ++i) {
                const results = [breaking(inputs[i]), falling(inputs[i])];
                if (results[0] !== expected[i][0] || results[1] !== expected[i][1])
                    console.log(`${name} ${conversion} ${String(inputs[i])}: ${results} instead of ${expected[i]}`);
                ++checks;
            }
        }
    }
}
console.log(checks);

// A switch in a loop, whose clauses leave the switch, the loop and the function.
function interpret(program, input) {
    let position = 0;
    let accumulator = input | 0;
    outer: for (;;) {
        switch (program[position++] | 0) {
            case 0:
                return accumulator;
            case 1:
                accumulator = (accumulator + 1) | 0;
                continue;
            case 2:
                accumulator = Math.imul(accumulator, 3);
                break;
            case 3:
                accumulator ^= 0x55;
                continue outer;
            case 4:
                break outer;
            case 6:
                position = accumulator & 1 ? 0 : position;
            case 7:
                accumulator = accumulator >> 1;
                break;
            default:
                throw new Error(`operation ${program[position - 1]}`);
        }
        accumulator = (accumulator + 7) | 0;
    }
    return -accumulator;
}
const programs = [
    [1, 2, 3, 0],
    [2, 2, 7, 4],
    [3, 6, 1, 0],
    [1, 5],
    [7, 7, 7, 2, 1, 4],
    [1, -1],
    [2, 2147483647],
];
let lines = [];
for (let round = 0; round < 200; ++round) {
    lines = programs.map(program => {
        try {
            return interpret(program, round);
        } catch (error) {
            return error.message;
        }
    });
}
console.log(lines.join());
