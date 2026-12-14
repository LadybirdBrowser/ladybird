// Captured `var` bindings get created with their initial value at the start of the function, apart from the assignment
// that their declaration makes.

function initializer() {
    var count = 0;
    return () => ++count;
}

function noInitializer() {
    const before = value;
    var value;
    return () => [before, value];
}

function functionDeclaration() {
    const before = declared;
    function declared() {}
    return () => [before, declared];
}

function parameterWithDefault(x = 3) {
    var x;
    return () => x;
}

function parameterCapturedByParameter(x, read = () => x) {
    var x;
    return () => [x, read];
}

initializer();
noInitializer();
functionDeclaration();
parameterWithDefault();
parameterCapturedByParameter(1);

function make(a) {
    var b;
    let c = 1;
    return () => [a, b, c];
}

make(2)();
