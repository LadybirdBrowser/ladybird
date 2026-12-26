// Stores fresh cells, constants and boxed numbers into cells that collections made old. The next minor collection only
// finds the fresh cells by the write barriers of the stores.

let globalBinding = null;

function makeStores() {
    let binding = null;
    return {
        element(target, value) {
            target.elements[3] = value;
        },
        named(target, value) {
            target.named = value;
        },
        added(target, value) {
            target.added = value;
        },
        pushed(target, value) {
            target.pushes.push(value);
        },
        environment(target, value) {
            binding = value;
        },
        global(target, value) {
            globalBinding = value;
        },
        literals(target, value) {
            target.literals = [0, value, "constant", 1.5, value];
        },
        constants(target) {
            target.elements[0] = "constant";
            target.elements[1] = 7;
            target.named = "constant";
            target.added = true;
            target.pushes.push("constant");
            binding = "constant";
            globalBinding = 7;
        },
        numbers(target, value, integer, double) {
            target.elements[0] = (integer + 1) | 0;
            target.elements[1] = double * 1.5;
            target.elements[2] = integer < double;
            target.named = (integer + 2) | 0;
            target.added = double * 2.5;
            target.pushes.push((integer + 3) | 0);
            binding = double * 3.5;
            globalBinding = integer > double;
        },
        read() {
            return binding;
        },
    };
}

function makeTarget() {
    return { elements: [0, 0, 0, 0], named: 0, pushes: [], literals: null };
}

// Collections of a heap with little in it are never minor ones.
const ballast = [];
for (let i = 0; i < 120_000; ++i) ballast.push({ i, text: [i, i, i, i, i, i, i, i] });

// Allocates enough for minor collections. What it makes stays reachable for a while, so that no allocation goes away.
const recent = new Array(64).fill(null);
function churn() {
    for (let i = 0; i < 400_000; ++i) recent[i % 64] = { i, text: [i, i, i, i, i, i, i, i] };
}

const describe = value => (value && value.fresh ? `fresh ${value.fresh.join()}` : String(value));

const stores = makeStores();
for (const name of Object.keys(stores)) {
    if (name === "read") continue;
    const store = stores[name];
    for (let i = 0; i < 3_000; ++i) store(makeTarget(), { fresh: [i] }, i, i + 0.5);

    const targets = [];
    for (let i = 0; i < 50; ++i) targets.push(makeTarget());
    gc();
    gc();
    for (let i = 0; i < targets.length; ++i) store(targets[i], { fresh: [i, name] }, i, i + 0.5);
    churn();

    for (const i of [0, 1, 25, 49]) {
        const { elements, named, added, pushes, literals } = targets[i];
        console.log(name, i, [...elements, named, added, ...pushes, ...(literals ?? [])].map(describe).join(" "));
    }
    console.log(name, describe(stores.read()), describe(globalBinding));
}
