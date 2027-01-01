// A test that negates its operand jumps on the operand itself.

function ifNot(a) {
    if (!a) return 1;
    return 2;
}

function ifNotLess(a, b) {
    if (!(a < b)) return 1;
    return 2;
}

function notOr(a, b) {
    if (!(a || b)) return 1;
    return 2;
}

function notAndTest(a, b) {
    if (!(a && b)) return 1;
    return 2;
}

function whileNot(iterator) {
    while (!iterator.done) iterator.done = true;
}

function doWhileNot(a, b) {
    do {
        a++;
    } while (!(a > b));
    return a;
}

function conditionalNot(a) {
    return (!a ? 1 : 2) + 1;
}

// The value of the negation is the value of the expression.
function notAnd(a, b) {
    return !a && b;
}

ifNot(0);
ifNotLess(1, 2);
notOr(0, 1);
notAndTest(0, 1);
whileNot({});
doWhileNot(1, 2);
conditionalNot(0);
notAnd(0, 1);
