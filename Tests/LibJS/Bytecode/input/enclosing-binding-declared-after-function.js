"use strict";

function outer(a) {
    let callbacks = [];
    function middle(list) {
        for (const item of list) callbacks.push(() => a + item);
        const late = 1;
        return () => late;
    }
    middle([1])();
    return callbacks[0]();
}

outer(1);
