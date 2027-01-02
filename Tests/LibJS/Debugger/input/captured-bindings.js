function makeClosure(value, early) {
    let doubled = value * 2;
    if (early) return doubled;
    const closure = () => ++doubled;
    closure();
    return [closure, value, doubled];
}

makeClosure(20, true);
makeClosure(20, false);

function leavesEnvironment(value, condition) {
    if (condition) (() => ++value)();
    return condition;
}

leavesEnvironment(1, false);
leavesEnvironment(1, true);

function capturesThis(early) {
    let local = 1;
    if (early) return this;
    const closure = () => this;
    return [closure, local];
}

capturesThis(false);

function sameName(value = 1, early) {
    var value;
    value = 5;
    if (early) return value;
    return () => value;
}

sameName(undefined, true);
