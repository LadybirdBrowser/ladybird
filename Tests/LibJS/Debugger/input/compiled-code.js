// The functions here run in JIT code when execution pauses, in builds with the JIT. What the debugger shows and does
// must not depend on that.

function pauseIf(condition) {
    if (condition) debugger;
}
globalThis.jit?.neverCompile(pauseIf);

function compile(hot, ...inlined) {
    for (const callee of [hot, ...inlined]) globalThis.jit?.prepare(callee);
    for (let i = 0; i < 50; ++i) hot(4, -1);
    globalThis.jit?.compile(hot);
    console.log(!globalThis.jit?.enabled || jit.isCompiled(hot));
}

function double(value, pauseAt) {
    let pair = { value, twice: value * 2 };
    pauseIf(value === pauseAt);
    return pair.twice;
}

function loop(count, pauseAt) {
    let sum = 0;
    let scale = count / 8;
    let doubled = 0;
    const unread = "unread";
    for (let i = 0; i < count; ++i) {
        doubled = double(i, pauseAt);
        sum += doubled;
    }
    return sum * scale;
}

compile(loop, double);
console.log(loop(100, 50));
console.log(loop(100, 50));

function debuggerInLoop(count, pauseAt) {
    let sum = 0;
    for (let i = 0; i < count; ++i) {
        if (i === pauseAt) debugger;
        sum += i;
    }
    return sum;
}

compile(debuggerInLoop);
console.log(debuggerInLoop(100, 50));

function throwIf(condition) {
    if (condition) throw new Error("thrown");
}

function catching(count, pauseAt, throwAt) {
    let caught = 0;
    for (let i = 0; i < count; ++i) {
        try {
            pauseIf(i === pauseAt);
            throwIf(i === throwAt);
        } catch (error) {
            caught += error.message.length;
            pauseIf(true);
        }
    }
    return caught;
}

compile(catching, throwIf);
console.log(catching(100, 50, 60));

function increment(object) {
    let value = object;
    let other = 0;
    try {
        value++;
    } catch {}
    return [typeof value, other];
}

const number = { valueOf: () => 1 };
function makePausing(shouldThrow) {
    return {
        valueOf() {
            debugger;
            if (shouldThrow) throw 1;
            return 1;
        },
    };
}

compile(() => increment(number), increment);
globalThis.jit?.compile(increment);
console.log(increment(makePausing(false)));
console.log(increment(makePausing(true)));

function firstArgument(parameter, object) {
    let list = arguments;
    +object;
    +object;
    return list[0];
}

compile(() => firstArgument(1, number), firstArgument);
globalThis.jit?.compile(firstArgument);
console.log(firstArgument(1, makePausing(false)));

function* generate(count, pauseAt) {
    let total = 0;
    for (let i = 0; i < count; ++i) {
        pauseIf(i === pauseAt);
        total += i;
        yield total;
    }
}

compile(() => [...generate(8, -1)], generate);
globalThis.jit?.compile(generate);
console.log([...generate(4, 2)]);
