// A join or a search of an empty array calls the runtime helper, which gives the empty string, false or -1 for it
// without exits.

function classNames(flags) {
    const classes = [];
    for (const key in flags) if (flags[key]) classes.push(key);
    return classes.join(" ");
}
jit.prepare(classNames);
for (let i = 0; i < 10; ++i) classNames({ completed: i & 1, editing: false });
jit.compile(classNames);
if (classNames({ completed: false }) !== "" || classNames({ completed: true }) !== "completed")
    throw new Error("wrong class names");

// CHECK-FUNCTION: classNames
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ArrayPrototypeJoin
// CHECK-COUNT-0: CallNative

function searches(list, value) {
    return (list.includes(value) ? 1 : 0) + list.indexOf(value);
}
jit.prepare(searches);
for (let i = 0; i < 10; ++i) {
    searches([], "a");
    searches(["a", "b"], "b");
}
jit.compile(searches);
if (searches([], "x") !== -1 || searches(["x"], "x") !== 1) throw new Error("wrong searches");
const holey = [, 1];
holey.length = 0;
if (searches(holey, undefined) !== -1 || searches(new Array(0), "x") !== -1) throw new Error("wrong searches");
if (jit.exitCount(searches) !== 0) throw new Error("searches exited");

// CHECK-FUNCTION: searches
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ArrayPrototypeIncludes
// CHECK: CallIntrinsic ArrayPrototypeIndexOf
// CHECK-COUNT-0: CallNative
