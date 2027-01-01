function unused() {
    return 1;
}
function used() {
    return 2;
}

function outer() {
    function innerUnused() {
        return 3;
    }
    return 4;
}

class Shape {
    unusedMethod() {
        return 5;
    }
    usedMethod() {
        return 6;
    }
}

const runsLater = () => {
    return 7;
};

used();
outer();
new Shape().usedMethod();
used();
runsLater();

// prettier-ignore
(function oneLiners() { function a() { return 8; } function b() { return 9; } b(); })();
