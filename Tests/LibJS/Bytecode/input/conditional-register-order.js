function foo(x) {
    return x ? 1 : 2;
}
foo();

function choose(condition, left, right) {
    return condition ? left : right;
}

const nested = (x, y) => (x ? (y ? 1 : 2) : 3);

function cleanup(condition, finish) {
    try {
        return condition ? 1 : 2;
    } finally {
        finish();
    }
}

function closeIterator(values) {
    for (const value of values) {
        return value ? 1 : 2;
    }
}

function captured(condition) {
    {
        let value = 1;
        return condition ? () => value : null;
    }
}

async function* asyncGenerator(condition) {
    return condition ? 1 : 2;
}

choose(true, 1, 2);
nested(false, true);
cleanup(true, () => {});
closeIterator([1]);
captured(true);
asyncGenerator(true).next();
