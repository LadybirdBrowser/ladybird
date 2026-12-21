// The legacy `caller` of a sloppy function called or constructed through a builtin that forwards its call, hot. The
// builtin's frame is skipped whether the interpreter called the builtin in a native frame or JIT code called the
// target directly, so the caller is the function that called the builtin.

function Constructed() {
    this.caller = Constructed.caller;
}
function constructOuter() {
    return Reflect.construct(Constructed, [1]).caller;
}

function applied() {
    return applied.caller;
}
function applyOuter() {
    return Reflect.apply(applied, null, [1]);
}

function called() {
    return called.caller;
}
function callOuter() {
    return called.call(null, 1);
}

function functionApplied() {
    return functionApplied.caller;
}
function functionApplyOuter() {
    return functionApplied.apply(null, [1]);
}

const cases = [
    [constructOuter, "constructOuter"],
    [applyOuter, "applyOuter"],
    [callOuter, "callOuter"],
    [functionApplyOuter, "functionApplyOuter"],
];
for (const [outer, name] of cases) {
    for (let i = 0; i < 2000; ++i) {
        const caller = outer();
        if (caller !== outer) throw new Error(`${name}: caller ${caller === null ? "null" : caller.name}`);
    }
}
console.log("ok");
