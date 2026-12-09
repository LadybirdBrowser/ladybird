function f() {}
// The rest parameter goes to the call directly.
function forward(...rest) {
    return f(...rest);
}
// The rest parameter is an array here, because the code reads it too.
function forwardAndRead(...rest) {
    return f(...rest) + rest.length;
}
// Other values go before the rest parameter, so the call takes an array.
function forwardWithMore(...rest) {
    return f(1, ...rest);
}
forward();
forwardAndRead();
forwardWithMore();
