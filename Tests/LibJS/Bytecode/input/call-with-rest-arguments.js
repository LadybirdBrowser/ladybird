function f() {}
// The rest parameter goes to the call directly.
function forward(...rest) {
    return f(...rest);
}
// The rest parameter is an array here, because the code reads it too.
function forwardAndRead(...rest) {
    return f(...rest) + rest.length;
}
// The call takes the explicit arguments followed by the rest parameter.
function forwardWithMore(...rest) {
    return f(1, 2, ...rest);
}
forward();
forwardAndRead();
forwardWithMore();
