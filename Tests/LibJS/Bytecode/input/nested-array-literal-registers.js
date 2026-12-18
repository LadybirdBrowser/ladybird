function nested(a, b) {
    return [[a + b, a - b], [[b + a, b - a]]];
}

function nestedWithSpread(a, b) {
    return [a + b, ...[a - b, b - a]];
}

nested(1, 2);
nestedWithSpread(1, 2);
