// The plain properties in front of the first other member of an object literal
// share a cached shape. Those behind it do not.

function spread(value, rest) {
    return { a: value, b: 1, ...rest, c: 2 };
}
function computed(value, key) {
    return { a: value, [key]: 1, b: 2 };
}
function nothingPlainInFront(rest) {
    return { ...rest, a: 1 };
}

spread(1, {});
computed(1, "key");
nothingPlainInFront({});
