function orZero(t) {
    return t | 0;
}
function shiftZero(t) {
    return t >> 0;
}
for (let i = 0; i < 50; i++) {
    orZero("7");
    orZero(1.5);
    orZero(i);
    shiftZero("7");
    shiftZero(1.5);
    shiftZero(i);
}
function halvedOr(a) {
    let y = a * 0.5;
    return orZero(+y);
}
function halvedShift(a) {
    let y = a * 0.5;
    return shiftZero(+y);
}
for (let i = 0; i < 3000; i++) {
    halvedOr(2 * (i & 7));
    halvedShift(2 * (i & 7));
}
print(halvedOr(3), halvedOr(5), halvedOr(-7), halvedShift(3), halvedShift(-7));
