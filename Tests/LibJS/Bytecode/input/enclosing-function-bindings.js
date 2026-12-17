"use strict";

function outer(a) {
    let b = a;
    function callee() {
        return b;
    }
    return () =>
        function inner() {
            a = b;
            return typeof a + callee();
        };
}

function blockFunctions() {
    let c = 1;
    {
        function first() {
            return c + typeof second;
        }
        function second() {
            return c;
        }
        return first();
    }
}

function capturedReads(x) {
    const y = 2;
    return function read() {
        let a = x;
        let b = y;
        let c = typeof x;
        return [a, b, c];
    };
}

outer(1)()();
blockFunctions();
capturedReads(1)();
