// Only the first occurrence of a parameter name gets a slot. Mapped arguments
// alias those slots and the parameter stores still run in source order.

function simple(a, b) {
    return () => a + b;
}

function sameName(a, b, a) {
    return () => a + b;
}

function mapped(a, b) {
    arguments[0] = 1;
    return () => a + b + arguments.length;
}

simple(1, 2);
sameName(1, 2, 3);
mapped(1, 2);
