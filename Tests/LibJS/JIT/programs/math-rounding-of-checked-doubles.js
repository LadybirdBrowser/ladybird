const doubles = new Float64Array(1);
function floored(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.floor(+Math.abs(a));
    return doubles[0];
}
function ceiled(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.ceil(+Math.abs(a));
    return doubles[0];
}
function rounded(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.round(+Math.abs(a));
    return doubles[0];
}
function truncated(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.trunc(+Math.abs(a));
    return doubles[0];
}
for (let i = 0; i < 2000; i++) {
    floored(i & 7);
    ceiled(i & 7);
    rounded(i & 7);
    truncated(i & 7);
}
print(
    floored(0.5),
    ceiled(0.5),
    rounded(2.5),
    floored(3),
    ceiled(-1.5),
    rounded(-0.6),
    truncated(-2.5),
    truncated(7.9)
);
