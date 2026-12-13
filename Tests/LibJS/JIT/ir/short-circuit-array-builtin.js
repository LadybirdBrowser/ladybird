// The callback always rejects the first element during warmup, so every's
// loop increment has no feedback when the caller is compiled.
function allDone(items) {
    return items.every(item => item.done);
}

const items = [{ done: false }, { done: false }];
jit.prepare(allDone);
for (let i = 0; i < 10; ++i) allDone(items);
jit.compile(allDone);

items[0].done = true;
if (allDone(items)) throw new Error("skipped the second element");
items[1].done = true;
if (!allDone(items)) throw new Error("wrong result after completing all elements");

// CHECK-FUNCTION: allDone
// CHECK-PASS: graph building
// CHECK: Int32Add ({{v[0-9]+}}, #i32:1)
