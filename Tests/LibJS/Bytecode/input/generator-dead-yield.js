function* deadYield() {
    return 1;
    yield 2;
}
deadYield().next();

function* deadYieldStar(iterable) {
    return 1;
    yield* iterable;
}
deadYieldStar([]).next();

async function* deadAsyncYield() {
    return 1;
    yield 2;
}
deadAsyncYield().next();

async function deadAwait() {
    return 1;
    await 2;
}
deadAwait();

async function* deadReturnInTry(x) {
    try {
        return;
        return 3;
    } finally {
        x = 0;
    }
}
deadReturnInTry().next();
