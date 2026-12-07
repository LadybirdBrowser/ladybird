function f() {
    let [a, ...b] = [1, 2, 3];
    return b;
}
f();

function restOnly(iterator) {
    const [...values] = iterator;
    return values;
}
restOnly([1, 2]);
