// Stack traces of errors made in a function called or constructed through a builtin that forwards its call, hot. The
// builtin's frame is left out whether the interpreter called the builtin in a native frame or JIT code called the
// target directly, so the stack, and the frames Error.stackTraceLimit counts, do not change once the caller is
// compiled. The same holds for Error.captureStackTrace and for errors that Reflect.construct makes itself.

function names(stack) {
    return stack
        .split("\n")
        .slice(1)
        .filter(line => line.length > 0)
        .map(line => {
            const name = line.trim().split(" ")[1];
            return name.includes(":") ? "<top level>" : name;
        })
        .join(",");
}

function Constructed() {
    this.stack = new Error().stack;
}
function applied() {
    return new Error().stack;
}
function captured() {
    const object = {};
    Error.captureStackTrace(object);
    return object.stack;
}
function capturedFromCaller() {
    const object = {};
    Error.captureStackTrace(object, capturedFromCaller);
    return object.stack;
}
class MyError extends Error {}

const cases = {
    construct: () => Reflect.construct(Constructed, [1]).stack,
    reflectApply: () => Reflect.apply(applied, null, [1]),
    call: () => applied.call(null, 1),
    apply: () => applied.apply(null, [1]),
    captureThroughCall: () => captured.call(null),
    captureFromCallerThroughApply: () => capturedFromCaller.apply(null, []),
    errorThroughConstruct: () => Reflect.construct(MyError, ["message"]).stack,
};

for (const limit of [10, 2, 1]) {
    Error.stackTraceLimit = limit;
    for (const [name, run] of Object.entries(cases)) {
        let first;
        for (let i = 0; i < 1000; ++i) {
            const result = names(run());
            if (i === 0) first = result;
            else if (result !== first) throw new Error(`${name}: ${result} after ${first}`);
        }
        console.log(`limit ${limit}, ${name}: ${first}`);
    }
}
