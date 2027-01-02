function increment(a) {
    var b = a + 1;
    return b;
}

function stores(o) {
    var { x, y } = o;
    var z;
    z = o.z;
    return x + y + z;
}

function readBeforeStore() {
    var x = x;
    return x;
}

function conditionalStore(condition) {
    if (condition) var x = 1;
    return x;
}

function unreadLocals(condition) {
    var unused;
    var writeOnly;
    if (condition) writeOnly = 1;
}

increment(3);
stores({ x: 1, y: 2, z: 3 });
readBeforeStore();
conditionalStore(false);
unreadLocals(false);
