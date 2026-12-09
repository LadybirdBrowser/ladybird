function normalOnly(x) {
    using r = x;
}
normalOnly(null);

function returnOnly(x) {
    using r = x;
    return 1;
}
returnOnly(null);

function breakAndReturn(x, y) {
    for (;;) {
        using r = x;
        if (y) break;
        return 1;
    }
    return 2;
}
breakAndReturn(null, true);

function throwOnly(x) {
    using r = x;
    throw 1;
}
try {
    throwOnly(null);
} catch {}

async function asyncReturnOnly(x) {
    await using r = x;
    return 1;
}
asyncReturnOnly(null);
