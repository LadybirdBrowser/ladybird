// The environment of a function is only created on the way to a closure, and captured bindings are in locals until then.

function returnsEarly(value, early) {
    var doubled = value * 2;
    if (early) return doubled;
    return () => doubled + value;
}

function makeFunction(outer) {
    return function goesBackToOuterEnvironment(value, condition) {
        if (condition) (() => value)();
        return outer;
    };
}

function bindsThis(early) {
    if (early) return this;
    return () => this;
}

function alwaysCreatesClosure(value) {
    return () => value;
}

returnsEarly(1, true);
returnsEarly(1, false);
makeFunction(1)(1, true);
bindsThis(true);
alwaysCreatesClosure(1);
