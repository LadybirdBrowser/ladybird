// Code that relies on captured variables keeping their values has to notice every way they can still change.

function warmUp(f, ...args) {
    let result;
    for (let i = 0; i < 3000; ++i) result = f(...args);
    return result;
}

// A function that was never called before assigns the variable.
(function () {
    var number = 1;
    let table = [10, 20, 30];
    const read = i => number + table[i];
    const assign = () => {
        number = 100;
        table = [1, 2, 3];
    };
    console.log(warmUp(read, 1));
    assign();
    console.log(read(1), warmUp(read, 1));
})();

// The assignment happens in a call from the code that relies on the variable.
(function () {
    var number = 1;
    let object = { value: 5 };
    const assign = () => {
        number = 2;
        object = { value: 50 };
    };
    const maybeAssign = now => {
        if (now) assign();
    };
    const read = now => {
        const before = number + object.value;
        maybeAssign(now);
        return before * 1000 + number + object.value;
    };
    console.log(warmUp(read, false), read(true), read(false));
})();

// Loops of the code that has the variables assign them many times.
(function () {
    var last = 0;
    const read = () => last;
    const seen = [];
    for (var i = 1; i < 4; ++i) {
        last = i;
        seen.push(warmUp(read));
    }
    while (last < 6) last = warmUp(read) + 1;
    do {
        last = warmUp(read) * 2;
    } while (last < 40);
    seen.push(read());
    for (last of [7, 8]) seen.push(warmUp(read));
    for (last in { a: 1, b: 2 }) seen.push(warmUp(read));
    for (; last !== "bxx"; last += "x") seen.push(warmUp(read));
    console.log(seen.join());
})();

// Two assignments one after the other, on different paths, and in clauses that run on the way out.
(function () {
    const make = path => {
        var a, b;
        let c = 1;
        const read = () => `${a} ${b} ${c}`;
        a = 1;
        console.log(warmUp(read));
        if (path) b = "then";
        else b = "else";
        console.log(warmUp(read));
        try {
            c = 2;
            console.log(warmUp(read));
            if (path) return;
        } finally {
            c = 3;
            console.log(warmUp(read));
        }
    };
    make(false);
    make(true);
})();

// Parameters have their values before anything assigns them.
(function () {
    function simple(parameter) {
        const read = () => parameter;
        const first = warmUp(read);
        parameter = "assigned";
        return `${first} ${read()} ${warmUp(read)}`;
    }
    function mapped(parameter) {
        const read = () => parameter;
        const first = warmUp(read);
        arguments[0] = "mapped";
        return `${first} ${read()} ${warmUp(read)}`;
    }
    function withDefault(parameter = "default") {
        const read = () => parameter;
        const first = warmUp(read);
        parameter = "assigned";
        return `${first} ${read()} ${warmUp(read)}`;
    }
    console.log(simple("passed"), mapped("passed"), withDefault());
})();

// Every closure of a function has its own variables.
(function () {
    const make = value => () => value;
    const first = make("first");
    console.log(warmUp(first));
    const second = make("second");
    console.log(second(), first(), warmUp(second), warmUp(first));
})();

// Names that are only looked up as the code runs.
(function () {
    var number = 1;
    const read = () => number;
    console.log(warmUp(read));
    const assign = object => {
        with (object) number = 2;
    };
    assign({ number: 0 });
    console.log(read());
    assign({});
    console.log(read(), warmUp(read));
})();
(function () {
    var number = 1;
    const read = () => number;
    console.log(warmUp(read));
    eval("number = 2");
    console.log(read(), warmUp(read));
    (0, eval)("var number = 3");
    console.log(read());
    const later = () => eval("number = 4");
    later();
    console.log(read(), warmUp(read));
})();

// Function declarations, also in blocks, whose names are variables outside of them too.
(function () {
    const read = () => (typeof declared === "function" ? declared() : declared);
    function declared() {
        return "function";
    }
    console.log(warmUp(read));
    declared = "assigned";
    console.log(read(), warmUp(read));

    const readInner = () => (inner ? inner() : "nothing");
    console.log(warmUp(readInner));
    {
        function inner() {
            return "inner";
        }
    }
    console.log(warmUp(readInner));
    {
        function inner() {
            return "other inner";
        }
    }
    console.log(readInner(), warmUp(readInner));
})();

// Generators keep their variables between runs.
(function () {
    function* steps() {
        var step = "first";
        const read = () => step;
        yield warmUp(read);
        step = yield warmUp(read);
        yield warmUp(read);
    }
    const generator = steps();
    console.log(generator.next().value, generator.next().value, generator.next("sent").value);
})();

// Variables in their dead zone.
(function () {
    const read = () => late;
    const attempt = () => {
        try {
            return read();
        } catch (error) {
            return error.name;
        }
    };
    console.log(warmUp(attempt));
    let late = "initialized";
    console.log(warmUp(attempt));
    late = "assigned";
    console.log(attempt(), warmUp(attempt));
})();

// Functions outlive the code that created them, which gets compiled again if the collector dropped it.
(function () {
    const collect = typeof gc === "function" ? gc : () => {};
    function make(start) {
        var inFunction = start;
        {
            let inBlock = start + 1;
            return {
                read: () => inFunction + inBlock,
                assign: () => {
                    inFunction = 100;
                    inBlock = 200;
                },
            };
        }
    }
    const first = make(1);
    console.log(warmUp(first.read));
    collect();
    collect();
    const second = make(10);
    console.log(warmUp(second.read), warmUp(first.read));
    collect();
    second.assign();
    console.log(second.read(), first.read(), warmUp(second.read), warmUp(first.read));
    first.assign();
    console.log(second.read(), first.read(), warmUp(first.read));
})();

(function () {
    const collect = typeof gc === "function" ? gc : () => {};
    const makers = [];
    function make(start) {
        {
            let inBlock = start;
            makers.push({ read: () => inBlock, assign: () => (inBlock = "assigned") });
        }
    }
    make("first");
    collect();
    collect();
    make("second");
    makers[0].read();
    const { read, assign } = makers[1];
    console.log(warmUp(read));
    assign();
    console.log(read(), makers[0].read(), warmUp(read));
})();
